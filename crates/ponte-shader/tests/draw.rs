use std::time::{Duration, Instant};

use ponte_core::{PonteError, Result};
use ponte_shader::{check, draw};

/// `None` without a GPU, unless PONTE_TEST_GPU says that there has to be one.
fn picture(source: &str, size: (f32, f32), pixels: (u32, u32)) -> Option<Result<Vec<u8>>> {
    let drawn = draw(source, size, pixels, Instant::now() + Duration::from_secs(20));
    let drawn = drawn.map(|rgba| rgba.expect("a turn within that time"));
    if matches!(drawn, Err(PonteError::Unsupported(_))) && std::env::var_os("PONTE_TEST_GPU").is_none() {
        eprintln!("skipped: {drawn:?}");
        return None;
    }
    Some(drawn)
}

fn pixel(rgba: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
    rgba[(y * width + x) * 4..][..4].try_into().unwrap()
}

fn error(source: &str) -> String {
    check(source).expect_err(source).to_string()
}

#[test]
fn a_fill_is_drawn_in_points_with_premultiplied_alpha() {
    let source = "fn fill(at: vec2f, size: vec2f) -> vec4f {
        if at.x > 100.0 { return vec4f(1.0, 0.0, 0.0, 0.5); }
        return vec4f(at / size, 0.0, 1.0);
    }";
    // Wider than one tile, and not a multiple of it.
    for scale in [1, 2] {
        let (w, h) = (200 * scale, 150 * scale);
        let Some(rgba) = picture(source, (200.0, 150.0), (w, h)) else { return };
        let (rgba, scale, w) = (rgba.unwrap(), scale as usize, w as usize);
        assert_eq!(rgba.len(), w * h as usize * 4);
        assert_eq!(pixel(&rgba, w, 150 * scale, 140 * scale), [128, 0, 0, 128]);
        let [r, g, b, a] = pixel(&rgba, w, 50 * scale, 75 * scale);
        assert!(r.abs_diff(64) <= 1 && g.abs_diff(128) <= 1, "{r} {g}");
        assert_eq!((b, a), (0, 255));
    }
}

#[test]
fn ordinary_shaders_work() {
    let noise = "
        const OCTAVES = 5;
        var<private> seen: i32;
        fn hash(p: vec2f) -> f32 { return fract(sin(dot(p, vec2f(127.1, 311.7))) * 43758.5453); }
        fn noise(p: vec2f) -> f32 {
            let i = floor(p); let f = fract(p); let u = f * f * (3.0 - 2.0 * f);
            return mix(mix(hash(i), hash(i + vec2f(1, 0)), u.x), mix(hash(i + vec2f(0, 1)), hash(i + vec2f(1, 1)), u.x), u.y);
        }
        fn fill(at: vec2f, size: vec2f) -> vec4f {
            var p = at / size * 8.0; var sum = 0.0; var a = 0.5;
            for (var i = 0; i < OCTAVES; i++) { sum += a * noise(p); p *= 2.0; a *= 0.5; seen++; }
            return vec4f(vec3f(sum) * smoothstep(0.0, fwidth(p.x), 1.0), f32(seen) / 5.0);
        }";
    // What the CPU engine of Skia does not know: while, bits, and indexes that vary.
    let odd = "fn fill(at: vec2f, size: vec2f) -> vec4f {
            var colors = array(vec3f(1, 0, 0), vec3f(0, 1, 0), vec3f(0, 0, 1));
            var n = u32(at.x); while n >= 3u { n -= 3u; }
            return vec4f(colors[n], f32((1u << 3u) ^ 9u));
        }";
    let Some(rgba) = picture(noise, (300.0, 200.0), (300, 200)) else { return };
    let rgba = rgba.unwrap();
    assert!(rgba.chunks(4).all(|p| p[3] == 255));
    let (low, high) = rgba.chunks(4).fold((255, 0), |(l, h), p| (p[0].min(l), p[0].max(h)));
    assert!(low < 90 && high > 150, "{low} {high}");
    let rgba = picture(odd, (30.0, 1.0), (30, 1)).unwrap().unwrap();
    assert_eq!([pixel(&rgba, 30, 0, 0), pixel(&rgba, 30, 4, 0)], [[255, 0, 0, 255], [0, 255, 0, 255]]);
}

#[test]
fn endless_loops_end() {
    let shaders = [
        "fn fill(at: vec2f, size: vec2f) -> vec4f { var x = at.x; loop { x = sin(x) + 1.0; if x > 9.0 { break; } } return vec4f(x); }",
        "fn slow(v: f32) -> f32 { var x = v; for (var i = 0; i < 100000; i++) { x = sin(x); } return x; }
         fn fill(at: vec2f, size: vec2f) -> vec4f {
            var x = at.x;
            for (var i = 0; i < 100000; i++) { for (var j = 0; j < 100000; j++) { x += slow(x); } }
            return vec4f(x);
         }",
        // In the part of a loop that runs between rounds.
        "fn fill(at: vec2f, size: vec2f) -> vec4f {
            var x = at.x; var i = 0;
            loop { if i > 100000 { break; } continuing { i++; loop { x = cos(x); if x > 9.0 { break; } } } }
            return vec4f(x);
         }",
    ];
    for source in shaders {
        let start = Instant::now();
        // One pixel, so that its work ends it, and not the time, on slow machines too.
        let Some(drawn) = picture(source, (1.0, 1.0), (1, 1)) else { return };
        assert!(matches!(&drawn, Err(PonteError::LimitExceeded(why)) if why.contains("too much work")), "{drawn:?}");
        println!("{:?}", start.elapsed());
    }
    // The GPU still works.
    let red = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1, 0, 0, 1); }";
    assert_eq!(picture(red, (1.0, 1.0), (1, 1)).unwrap().unwrap(), [255, 0, 0, 255]);
}

#[test]
fn long_loops_do_not_hold_up_the_driver() {
    let loops = [
        "for (var i = 0; i < COUNT; i++) { x = sin(x) + 1.0; }",
        "for (var i = 0; i < COUNT; i++) { x = sin(x) + 1.0; if x > 1.0 { continue; } y += x; }",
        "var i = 0; loop { x = sin(x) + 1.0; continuing { i++; break if i >= COUNT; } }",
        "for (var i = 0; i < COUNT; i++) { x = sin(x) + 1.0; if x > 5.0 { break; } y += x; if y < -5.0 { break; } }",
        // All that decides when these end starts from constants.
        "for (var i = 0; i < 60000; i++) { x += 1.0; if i == COUNT { return vec4f(0.5); } }",
        "for (var i = 0; i < 60000; i++) { x += 1.0; switch i { case COUNT: { return vec4f(0.5); } default: {} } }",
        "for (var i = 0; i < COUNT; i++) { x = sin(x); if i == 50000 { return vec4f(0.5); } }",
        "for (var i = 0u; ; i++) { x = sin(x); if ends(i, COUNT) { break; } }",
    ];
    for code in loops {
        let draw = |count: &str| {
            let code = code.replace("COUNT", count);
            let start = "fn ends(i: u32, count: u32) -> bool { if i > count { return true; } return false; }
                fn fill(at: vec2f, size: vec2f) -> vec4f { var x = at.x; var y = at.y;";
            picture(&format!("{start} {code} return vec4f(x, y, 0.0, 1.0); }}"), (1.0, 1.0), (1, 1))
        };
        let Some(drawn) = draw("4000") else { return };
        assert!(drawn.is_ok(), "{drawn:?} {code}");
        let drawn = draw("30000").unwrap();
        let is_refused = matches!(&drawn, Err(PonteError::LimitExceeded(why)) if why.contains("too much work"));
        assert!(is_refused, "{drawn:?} {code}");
    }
}

/// The budget is taken between rounds, which such a loop never gets to.
#[test]
fn a_loop_that_ends_in_its_first_round_is_paid_for() {
    let work = "x = sin(x) + 1.0; ".repeat(100);
    let looped = format!("loop {{ {work} if x > -9.0 {{ break; }} }}");
    let shaders = [
        format!("for (var i = 0; i < 3000; i++) {{ {looped} }}"),
        format!("for (var i = 0; i < 3000; i++) {{ loop {{ {looped} if x > -9.0 {{ break; }} }} }}"),
        "for (var i = 0; i < 3000; i++) { x = work(x); }".to_string(),
    ];
    for body in shaders {
        let source = format!(
            "fn work(v: f32) -> f32 {{ var x = v; loop {{ {work} if x > -9.0 {{ return x; }} }} return x; }}
             fn fill(at: vec2f, size: vec2f) -> vec4f {{ var x = at.x; {body} return vec4f(x); }}"
        );
        let Some(drawn) = picture(&source, (1.0, 1.0), (1, 1)) else { return };
        assert!(matches!(&drawn, Err(PonteError::LimitExceeded(why)) if why.contains("too much work")), "{drawn:?}");
    }
}

/// Such as the light of a ray that hits nothing.
#[test]
fn a_loop_that_is_not_reached_costs_nothing() {
    let work = "x = sin(x) + 1.0; ".repeat(100);
    let looped = format!("for (var j = 0; j < 9; j++) {{ {work} }}");
    let shaders = [
        format!("if x < -9.0 {{ {looped} }}"),
        "if x < -9.0 { x = work(x); }".to_string(),
        format!("if x > -9.0 {{ continue; }} {looped}"),
    ];
    for body in shaders {
        let source = format!(
            "fn work(v: f32) -> f32 {{ var x = v; {looped} return x; }}
             fn fill(at: vec2f, size: vec2f) -> vec4f {{
                var x = at.x; for (var i = 0; i < 3000; i++) {{ {body} }} return vec4f(x);
             }}"
        );
        let Some(drawn) = picture(&source, (1.0, 1.0), (1, 1)) else { return };
        assert!(drawn.is_ok(), "{drawn:?} {body}");
    }
}

#[test]
fn a_slow_shader_does_not_take_others_with_it() {
    let red = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1, 0, 0, 1); }";
    let draw_red = || picture(red, (1.0, 1.0), (1, 1));
    if draw_red().is_none() {
        return;
    }
    // On a processor, this much code takes longer to compile than a shader may.
    let steps: String = (0..700).map(|i| format!("x = pow(abs(y), 1.{i}); y = atan2(x, y);\n")).collect();
    let slow = &format!(
        "fn fill(at: vec2f, size: vec2f) -> vec4f {{ var x = at.x; var y = at.y; {steps} return vec4f(x, y, 0.0, 1.0); }}"
    );
    let draw_slow = |side| {
        let start = Instant::now();
        let drawn = draw(slow, (9.0, 9.0), (side, side), start + Duration::from_secs(20));
        (drawn, start.elapsed())
    };
    std::thread::scope(|scope| {
        let first = scope.spawn(|| draw_slow(9));
        for _ in 0..20 {
            assert_eq!(draw_red().unwrap().unwrap(), [255, 0, 0, 255]);
            std::thread::sleep(Duration::from_millis(50));
        }
        let (drawn, took) = first.join().unwrap();
        println!("{took:?} {:?}", drawn.as_ref().err());
        if let Err(why) = drawn {
            assert!(why.to_string().contains("takes too long"), "{why}");
            // It is not compiled again for another size.
            let start = Instant::now();
            check(slow).unwrap();
            let checking = start.elapsed();
            let (again, took) = draw_slow(18);
            assert!(again.is_err() && took < checking + Duration::from_secs(2), "{took:?}");
        }
    });
    assert_eq!(draw_red().unwrap().unwrap(), [255, 0, 0, 255]);
}

#[test]
fn a_shader_has_to_be_done_in_time() {
    let red = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1, 0, 0, 1); }";
    if picture(red, (1.0, 1.0), (1, 1)).is_none() {
        return;
    }
    let late = draw(red, (9.0, 9.0), (9, 9), Instant::now());
    assert!(matches!(late, Ok(None)), "it did nothing wrong: {late:?}");
    for pixels in [(0, 9), (9, 4096)] {
        assert!(draw(red, (9.0, 9.0), pixels, Instant::now() + Duration::from_secs(9)).is_err());
    }
}

#[test]
fn messages_name_the_line() {
    assert!(error("fn fill(at: vec2f, size: vec2f) -> vec4f {\n  return vec4f(nope);\n}").contains("line 2"));
    assert!(error("\n\nfn fill(at vec2f)").contains("line 3"));
    // Found after parsing, when only the whole module is known.
    let late = error("fn fill(at: vec2f, size: vec2f) -> vec4f {\n  let x = 1.0;\n  return at;\n}");
    assert!(late.contains("in the function at line 1, `at` of line 1"), "{late}");
}

#[test]
fn what_a_fill_may_not_do_is_refused() {
    let fill = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1.0); }\n";
    let with = |more: &str| error(&format!("{fill}{more}"));
    assert!(error("").contains("fn fill"));
    assert!(error("fn fill(at: vec2f) -> vec4f { return vec4f(1.0); }").contains("fn fill"));
    assert!(with("@fragment fn main() {}").contains("Ponte adds its own"));
    assert!(with("@compute @workgroup_size(1) fn main() {}").contains("Ponte adds its own"));
    for global in [
        "@group(0) @binding(0) var<storage, read_write> x: array<u32>;",
        "@group(0) @binding(0) var<uniform> x: vec4f;",
        "@group(0) @binding(1) var x: texture_2d<f32>;",
        "var<workgroup> x: u32;",
    ] {
        assert!(with(global).contains("no textures or buffers"), "{global}");
    }
    assert!(check(&format!("enable f16;\n{fill}const x = 1.0h;")).is_err());
    assert!(with("override x: f32;").contains("needs a value"));
    assert!(check(&format!("{fill}/*")).is_err());
    assert!(check(&format!("{fill}var<private> ponte_budget: u32;")).is_err());
    assert!(check(&format!("{fill}{}", " ".repeat(70_000))).is_err());
}

#[test]
fn hostile_code_is_refused_quickly() {
    let fill = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1.0); }\n";
    let mut calls = String::from("fn g0(x: f32) -> f32 { return sin(x); }\n");
    for i in 1..40 {
        calls += &format!("fn g{i}(x: f32) -> f32 {{ return g{0}(g{0}(x)); }}\n", i - 1);
    }
    calls += "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(g39(at.x)); }";
    let mut types = String::from("struct S0 { a: vec4f, b: vec4f }\n");
    for i in 1..40 {
        types += &format!("struct S{i} {{ a: S{0}, b: S{0} }}\n", i - 1);
    }
    let deep = |open: &str, close: &str| {
        format!("fn fill(at: vec2f, size: vec2f) -> vec4f {{ return vec4f({}1.0{}); }}", open.repeat(5000), close.repeat(5000))
    };
    let chain = |first: &str, next: fn(usize) -> String| {
        // The last one first, so that following it goes through all the others.
        let rest: Vec<String> = (1..2000).rev().map(next).collect();
        format!("{fill}{}{first}", rest.concat())
    };
    let shaders = [
        calls,
        format!("{fill}{types}var<private> s: S39;"),
        format!("{fill}var<private> x: array<vec4f, 100000000>;"),
        format!("{fill}const x = array<f32, 2000000000>()[1];"),
        format!("{fill}fn f() {{ var x = array<f32, 2000000000>(); }}"),
        format!("{fill}fn f() -> u32 {{ return f(); }}"),
        deep("(", ")"),
        deep("-", ""),
        deep("sin(", ")"),
        deep("1.0+", ""),
        format!("{fill}fn f() {{ {}{} }}", "{".repeat(9000), "}".repeat(9000)),
        deep("1.0/**/+", ""),
        deep("-\u{200e}", ""),
        format!("{fill}fn f() {{ {} {{}} }}", "if true {}\u{200f}else ".repeat(3000)),
        deep("1.0//\r+", ""),
        deep("1.0+ // +\n", ""),
        format!("{fill}fn f() {{ {} {{}} }}", "if true {} else ".repeat(3500)),
        chain("alias a0 = f32;", |i| format!("alias a{i} = a{};", i - 1)),
        chain("const c0 = 1;", |i| format!("const c{i} = c{};", i - 1)),
        chain("fn h0() {}", |i| format!("fn h{i}() {{ h{}(); }}", i - 1)),
        chain("struct T0 { a: f32 }", |i| format!("struct T{i} {{ a: T{} }}", i - 1)),
        format!("{fill}fn f() {{ var x = 1u; x = {}x; }}", "~".repeat(20000)),
        format!("{fill}fn f() {{ var x = 1u; x = {}x; }}", "*&".repeat(20000)),
        format!("{fill}fn f() {{ var m = mat4x4f(); let x = m{}; }}", "[0]".repeat(9000)),
        format!("{fill}fn f() {{ var x = {}f32{}; }}", "array<".repeat(6000), ",1>".repeat(6000)),
    ];
    for source in shaders {
        let start = Instant::now();
        let checked = check(&source);
        println!("{:?} {checked:?}", start.elapsed());
        assert!(checked.is_err() && source.len() < 64 * 1024, "{}", &source[..200]);
        assert!(start.elapsed() < Duration::from_secs(3));
    }
}

#[test]
fn code_that_grows_when_it_is_read_is_refused_before_that() {
    let fill = "fn fill(at: vec2f, size: vec2f) -> vec4f { return vec4f(1.0); }\n";
    let doubled = |first: &str, next: fn(usize) -> String| -> Vec<String> {
        std::iter::once(first.to_string()).chain((1..40).map(next)).collect()
    };
    let constants = doubled("const c0 = array(1.0, 1.0);", |i| format!("const c{i} = array(c{0}, c{0});", i - 1));
    let structs = doubled("struct S0 { a: f32 }", |i| format!("struct S{i} {{ a: S{0}, b: S{0} }}", i - 1));
    let shadows = "{ const a = array(a, a); ".repeat(40);
    let shaders = [
        format!("{fill}{}fn f() {{ let x = c39; }}", constants.concat()),
        format!("{fill}{}fn f() {{ let x = c39; }}", constants.iter().rev().cloned().collect::<String>()),
        format!("{fill}fn f() {{ {} let x = c39; }}", constants.concat()),
        format!("{fill}{}const x = -S39();", structs.concat()),
        format!("{fill}const a = array(1.0, 1.0); fn f() {{ {shadows} let x = a; {} }}", "}".repeat(40)),
        // Spaces for the parser, though not for Rust, and signs that only it takes for a part of a name.
        format!("{fill}{}fn f() {{ let x = c39; }}", constants.concat().replace("const ", "const\u{200e}")),
        format!("{fill}{}fn f() {{ let x =\u{200f}c39; }}", constants.concat().replace("(c", "(\u{200f}c")),
        format!("{fill}{}fn f() {{ let x = c\u{301}39; }}", constants.concat().replace('c', "c\u{301}").replace("c\u{301}onst", "const")),
        format!("{fill}{}fn f() {{ let x = c\u{b7}39; }}", constants.concat().replace(" c", " c\u{b7}").replace("(c", "(c\u{b7}")),
        // Used often, instead of growing.
        format!("{fill}{}fn f() {{ {} }}", constants[..10].concat(), "_ = c9;".repeat(4000)),
        // Empty values are written out as well.
        format!("{fill}const x = array<f32, 300000000>() == array<f32, 300000000>();"),
        format!("{fill}const x = -array<f32, 0xfffffff>();"),
        format!("{fill}const x = -array<f32, 1024 * 1024 * 256>();"),
        format!("{fill}const N = 300000000; const x = -array<f32, N>();"),
        format!("{fill}const N = 0 - (0 - 300000000); const x = -array<f32, N>();"),
        format!("{fill}const N = 1000 * M; const M = 1000 * 300; const x = -array<f32, N>();"),
        format!("{fill}const x = -array<f32, 1 << 27>();"),
        format!("{fill}const x = -array<f32, (1 << 29) - 1>();"),
        format!("{fill}const x = -array<f32, (1 << 29)>();"),
        format!("{fill}const N = 1 << 27; const x = -array<f32, N>();"),
        format!("{fill}const reverseBits = 8u; fn f() {{ const x = -array<f32, reverseBits(8u)>(); }}"),
        format!("{fill}const x = -array<array<f32, (3 > 2) + 300000000>, 2>();"),
        format!("{fill}const N = M; const M = 300000000; const x = -array<f32, N,>();"),
        format!("{fill}fn f() {{ const N = 4; }} fn g() {{ const N = 300000000; const x = -array<f32, N>(); }}"),
        format!("{fill}alias A = array/**/<f32, 300000000>; const x = -A();"),
        format!("{fill}struct B {{ a: array<f32, 300000000> }} const x = -B();"),
    ];
    for source in shaders {
        let start = Instant::now();
        let why = error(&source);
        assert!(["too large", "length of an array", "same name"].iter().any(|part| why.contains(part)), "{why}");
        assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
    }

    // What ordinary shaders do with constants.
    let colors = "vec3f(0.1, 0.2, 0.3),".repeat(64);
    check(&format!(
        "const COUNT: u32 = 64u; const colors = array<vec3f, COUNT>({colors});
         struct Ray {{ size: vec2f, at: array<f32, 4> }}
         alias Weights = array<array<f32, 8>, 16,>;
         const size = Ray(vec2f(1.0), array(1.0, 2.0, 3.0, 4.0));
         fn far() -> f32 {{ const step = 0.5; return step * size.size.x; }}
         fn fill(at: vec2f, whole: vec2f) -> vec4f {{
            const step = step(0.0, 1.0); var weights: Weights; weights[1][2] = step;
            const HALF = 4 * 2; var more = array<f32, HALF * (2 + HALF)>(); more[1] = step;
            var sum = colors[u32(at.x) % COUNT] * far();
            {}
            return vec4f(sum, weights[1][2]);
         }}",
        "sum += colors[u32(sum.x) % COUNT];".repeat(50)
    ))
    .unwrap();
}

#[test]
fn a_shader_cannot_change_the_code_around_it() {
    let returns = "{ return vec4f(1.0); }";
    for own in [
        "fn clamp(e: vec4f, a: vec4f, b: vec4f) -> vec4f { return e; }",
        "fn min(a: f32, b: f32) -> f32 { return a; }",
        "alias vec4 = vec4f;",
        "struct f32 { x: i32 }",
        "const u32 = 1;",
        "var<private> min: i32;",
    ] {
        let why = error(&format!("{own} fn fill(at: vec2f, size: vec2f) -> vec4f {returns}"));
        assert!(why.contains("WGSL itself"), "{own}: {why}");
    }
}

/// The deepest code that is accepted, in every way there is to nest it.
#[test]
fn deep_code_within_the_limits_can_be_drawn() {
    let returns = |x: &str| format!("fn fill(at: vec2f, size: vec2f) -> vec4f {{ return vec4f({x}); }}");
    let chain = (1..390).map(|i| format!("fn h{i}(x: f32) -> f32 {{ return h{}(x); }}\n", i - 1));
    let shaders = [
        returns(&format!("{}at.x", "at.y+".repeat(190))),
        returns(&format!("{}at.x{}", "(".repeat(100), ")".repeat(100))),
        returns(&format!("{}at.x", "-(1.0)*".repeat(130))),
        format!("fn h0(x: f32) -> f32 {{ return x; }}\n{}{}", chain.collect::<String>(), returns("h389(at.x)")),
        format!(
            "fn fill(at: vec2f, size: vec2f) -> vec4f {{ var x = 0.0; {} {{ x = 1.0; }} return vec4f(x); }}",
            (0..95).map(|i| format!("if at.x < {i}.0 {{ x = {i}.0; }} else ")).collect::<String>()
        ),
        format!(
            "fn fill(at: vec2f, size: vec2f) -> vec4f {{ var x = 0.0; {} x += 0.1; {} return vec4f(x); }}",
            "for (var i = 0; i < 2; i++) { ".repeat(12),
            "}".repeat(12)
        ),
        format!(
            "fn fill(at: vec2f, size: vec2f) -> vec4f {{ var x = 0.0; {} x = 1.0; {} return vec4f(x); }}",
            "if at.x > 1.0 { ".repeat(100),
            "}".repeat(100)
        ),
    ];
    for source in shaders {
        let start = Instant::now();
        if let Some(drawn) = picture(&source, (64.0, 64.0), (64, 64)) {
            assert!(drawn.is_ok(), "{:?} {}", drawn.err(), &source[..150]);
        }
        println!("{:?}", start.elapsed());
    }
}
