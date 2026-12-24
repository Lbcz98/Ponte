use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use ponte_core::{DesignNode, Guid, PonteError, Result};
use ponte_plugin::{Answer, Plugin, MAX_LAYERS, MAX_PLUGIN_BYTES};

type Design = BTreeMap<Guid, DesignNode>;

fn guid(id: u32) -> Guid {
    Guid::new(1, id)
}

/// Layers by id, parent and text.
fn design(layers: &[(u32, u32, &str)]) -> Design {
    let mut design = Design::new();
    for &(id, parent, text) in layers {
        let mut node = DesignNode::empty(guid(id), "TEXT");
        node.name = format!("Layer {id}");
        node.text = Some(text.into());
        node.parent = (parent > 0).then(|| guid(parent));
        design.insert(guid(id), node);
        if let Some(parent) = design.get_mut(&guid(parent)) {
            parent.children.push(guid(id));
        }
    }
    design
}

fn run(wat: &str) -> Result<Answer> {
    let design = design(&[(1, 0, "One"), (2, 1, "Two")]);
    Plugin::new(&wat::parse_str(wat).unwrap())?.run(&[guid(1)], |g| design.get(g), "")
}

/// A plugin with this body of `run`. The answer can be at 0, and the input is at 65536.
fn plugin(answer: &str, more: &str, body: &str) -> String {
    let answer = answer.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"(module (memory (export "memory") 300) (data (i32.const 0) "{answer}") {more}
        (func (export "alloc") (param i32) (result i32) (i32.const 65536))
        (func (export "run") (param $at i32) (param $size i32) (result i64) {body}))"#
    )
}

fn answers(answer: &str) -> Result<Answer> {
    run(&plugin(answer, "", &format!("(i64.const {})", answer.len())))
}

#[test]
fn it_gets_the_layers_and_answers_with_edits() {
    // Gives its input back, as a message that ends the quotes itself.
    let echo = plugin("", "", "(i64.or (i64.shl (i64.extend_i32_u (local.get $at)) (i64.const 32)) (i64.extend_i32_u (local.get $size)))");
    let why = run(&echo).unwrap_err().to_string();
    assert!(why.contains("unknown field `layers`"), "{why}");

    let edits = r#"{"edits":[{"op":"text","guid":"1:2","text":"New"}],"message":"Done"}"#;
    let answer = answers(edits).unwrap();
    assert_eq!((answer.edits.len(), &answer.message[..]), (1, "Done"));
    assert_eq!(answer.edits[0]["text"], "New");
    assert_eq!(answers("{}").unwrap(), Answer::default());
}

#[test]
fn edits_are_only_for_the_layers_it_was_given() {
    for guid in [r#""1:3""#, r#""0:0""#, "null", "7", r#"{"session_id":9,"local_id":1}"#, r#"["1:1"]"#] {
        let why = answers(&format!(r#"{{"edits":[{{"op":"visible","guid":{guid},"visible":false}}]}}"#)).unwrap_err();
        assert!(why.to_string().contains("not for a layer that it was given"), "{guid}: {why}");
    }
    assert!(answers(r#"{"edits":["text"]}"#).is_err());
    assert!(answers(r#"{"edits":[{"op":"visible","guid":{"session_id":1,"local_id":1},"visible":false}]}"#).is_ok());
}

#[test]
fn a_second_layer_in_an_edit_must_be_given_too() {
    let named = |fields: &str| answers(&format!(r#"{{"edits":[{{"op":"reparent","guid":"1:2",{fields}}}]}}"#));
    assert_eq!(named(r#""parent":"1:1""#).unwrap().edits.len(), 1);
    for fields in [r#""parent":"1:9""#, r#""parent":"0:1""#, r#""parent":7"#, r#""parent":null"#, r#""of":"1:9""#] {
        let error = named(fields).unwrap_err().to_string();
        assert!(error.contains("not for a layer that it was given"), "{fields}: {error}");
    }
}

#[test]
fn an_answer_that_makes_no_sense_is_refused() {
    let deep = "[".repeat(100_000);
    for (answer, why) in [
        ("", "cannot be read"),
        ("null", "cannot be read"),
        ("{\"edits\":1}", "cannot be read"),
        ("{\"edit\":[]}", "unknown field `edit`"),
        (&deep[..60_000], "cannot be read"),
        ("{\"error\":\"choose a text\"}", "the plugin says: choose a text"),
    ] {
        let error = answers(answer).unwrap_err().to_string();
        assert!(error.contains(why), "{error}");
    }
    let lines = answers(r#"{"message":"Done\nSaved in design.ponte.\u2028Or\rnot"}"#).unwrap().message;
    assert_eq!(lines, "Done Saved in design.ponte. Or not");
    let long = format!("{{\"message\":\"{}\"}}", "é".repeat(5000));
    assert_eq!(answers(&long).unwrap().message.chars().count(), 2000);
    for (place, why) in [("0xffffffff00000001", "outside"), ("0x0000000100ffffff", "too large"), ("0x012bfff000000011", "outside")] {
        let error = run(&plugin("", "", &format!("(i64.const {place})"))).unwrap_err().to_string();
        assert!(error.contains(why), "{place}: {error}");
    }
}

#[test]
fn it_can_reach_nothing_outside() {
    for import in [
        r#"(import "wasi_snapshot_preview1" "fd_write" (func (param i32 i32 i32 i32) (result i32)))"#,
        r#"(import "env" "memory" (memory 1))"#,
        r#"(import "env" "now" (global i64))"#,
        r#"(import "env" "x\nSaved in design.ponte.\1b[2J" (func))"#,
    ] {
        let error = run(&format!("(module {import})")).unwrap_err().to_string();
        assert!(error.contains("no access to anything outside") && !error.contains(['\n', '\u{1b}']), "{error}");
    }
    assert!(run("(module)").unwrap_err().to_string().contains("does not export `memory`"));
    let no_run = r#"(module (memory (export "memory") 1) (func (export "alloc") (param i32) (result i32) (i32.const 0)))"#;
    assert!(run(no_run).unwrap_err().to_string().contains("does not export `run("));
}

#[test]
fn hostile_plugins_end_quickly() {
    let forever = "(loop $l (br $l)) (unreachable)";
    let body = |body: &str| plugin("{}", "", &format!("{body} (i64.const 2)"));
    let cases = [
        ("a loop", plugin("", "", forever), "takes too long"),
        ("a loop at the start", format!("(module (func $f {forever}) (start $f))"), "not a plugin"),
        ("a loop in alloc", format!(r#"(module (memory (export "memory") 1) (func (export "alloc") (param i32) (result i32) {forever}) (func (export "run") (param i32 i32) (result i64) (i64.const 0)))"#), "takes too long"),
        ("recursion", plugin("", "(func $f (call $f))", "(call $f) (i64.const 0)"), "calls itself too often"),
        ("a crash", plugin("", "", "(unreachable)"), "has crashed"),
        ("a division", plugin("", "", "(i64.div_u (i64.const 1) (i64.const 0))"), "has failed"),
        ("reading outside", plugin("", "", "(i64.load (i32.const -1))"), "has failed"),
        ("filling memory again and again", body("(loop $l (memory.fill (i32.const 0) (i32.const 1) (i32.const 19000000)) (br $l))"), "takes too long"),
        ("copying memory again and again", body("(loop $l (memory.copy (i32.const 1) (i32.const 0) (i32.const 19000000)) (br $l))"), "takes too long"),
        ("too much memory at the start", r#"(module (memory (export "memory") 60000))"#.into(), "has failed"),
        ("too large a table", r#"(module (memory (export "memory") 1) (table 1000000000 funcref))"#.into(), "has failed"),
        ("blocks with several values", body("(block (result i32 i32) (i32.const 1) (i32.const 2)) (drop) (drop)"), "not a plugin"),
        ("more memories", r#"(module (memory (export "memory") 1) (memory 1))"#.into(), "not a plugin"),
    ];
    for (name, wat, why) in cases {
        let start = Instant::now();
        let error = run(&wat).unwrap_err().to_string();
        assert!(error.contains(why), "{name}: {error}");
        println!("{name}: {:?}", start.elapsed());
        assert!(start.elapsed() < Duration::from_secs(60), "{name}: {:?}", start.elapsed());
    }
    // It is told that there is no more memory, and can go on.
    let grow = "(if (i32.ne (memory.grow (i32.const 60000)) (i32.const -1)) (then (unreachable)))";
    assert!(run(&body(grow)).is_ok());
}

#[test]
fn what_is_not_a_program_is_refused() {
    let whole = wat::parse_str(plugin("{}", "", "(i64.const 2)")).unwrap();
    assert!(Plugin::new(&whole).is_ok());
    let design = design(&[(1, 0, "One")]);
    for end in 0..whole.len() {
        // Cut between two parts, it is still a program.
        let cut = Plugin::new(&whole[..end]);
        assert!(end >= 8 || cut.is_err(), "{end}");
        let _ = cut.and_then(|plugin| plugin.run(&[guid(1)], |g| design.get(g), ""));
    }
    // Whatever changes, it ends in an answer or an error.
    for at in 0..whole.len() {
        for bit in 0..8 {
            let mut changed = whole.clone();
            changed[at] ^= 1 << bit;
            if let Ok(plugin) = Plugin::new(&changed) {
                let _ = plugin.run(&[guid(1)], |g| design.get(g), "");
            }
        }
    }
    assert!(matches!(Plugin::new(&vec![0; MAX_PLUGIN_BYTES + 1]), Err(PonteError::LimitExceeded(_))));
    assert!(Plugin::open(&std::env::temp_dir()).is_err());
}

#[test]
fn each_run_starts_from_the_beginning() {
    let count = "(i32.store8 (i32.const 12) (i32.add (i32.load8_u (i32.const 12)) (i32.const 1))) (i64.const 15)";
    let design = design(&[(1, 0, "One")]);
    let plugin = Plugin::new(&wat::parse_str(plugin(r#"{"message":"0"}"#, "", count)).unwrap()).unwrap();
    for _ in 0..3 {
        assert_eq!(plugin.run(&[guid(1)], |g| design.get(g), "").unwrap().message, "1");
    }
}

#[test]
fn layers_come_once_and_after_their_parent() {
    // Answers with the guids in its input: `"guid":"1:2"`.
    let body = r#"(local $to i32) (local.set $to (i32.const 12)) (local.set $size (i32.add (local.get $at) (local.get $size)))
      (loop $next
        (if (i64.eq (i64.load (local.get $at)) (i64.const 0x3122_3a22_6469_7567)) (then
          (i32.store8 (local.get $to) (i32.load8_u offset=9 (local.get $at)))
          (local.set $to (i32.add (local.get $to) (i32.const 1)))))
        (local.set $at (i32.add (local.get $at) (i32.const 1)))
        (br_if $next (i32.lt_u (local.get $at) (local.get $size))))
      (i32.store16 (local.get $to) (i32.const 0x7d22))
      (i64.extend_i32_u (i32.add (local.get $to) (i32.const 2)))"#;
    let plugin = Plugin::new(&wat::parse_str(plugin(r#"{"message":""#, "", body)).unwrap()).unwrap();
    let mut design = design(&[(1, 0, ""), (2, 1, ""), (3, 2, ""), (4, 1, ""), (5, 0, "")]);
    let order = |design: &Design, roots: &[u32]| {
        let roots: Vec<Guid> = roots.iter().map(|id| guid(*id)).collect();
        plugin.run(&roots, |g| design.get(g), "").map(|answer| answer.message)
    };
    assert_eq!(order(&design, &[1]).unwrap(), "1234");
    assert_eq!(order(&design, &[3, 5, 1, 1, 2]).unwrap(), "51234");
    assert!(matches!(order(&design, &[9]), Err(PonteError::NodeNotFound(_))));
    // A broken file may have circles.
    design.get_mut(&guid(3)).unwrap().children.push(guid(1));
    design.get_mut(&guid(1)).unwrap().parent = Some(guid(3));
    assert_eq!(order(&design, &[1]).map_err(|e| e.to_string()), Ok("1234".into()));
    for id in 10..10 + MAX_LAYERS as u32 {
        design.get_mut(&guid(5)).unwrap().children.push(guid(id));
        design.insert(guid(id), DesignNode::empty(guid(id), "FRAME"));
    }
    assert!(matches!(order(&design, &[5]), Err(PonteError::LimitExceeded(_))));
}
