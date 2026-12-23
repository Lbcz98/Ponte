use std::fs;
use std::path::Path;

use crate::{PonteError, Result};

/// Fails if writing to `out` would destroy something: one of the files that were read, under this or
/// another name, or any other design.
pub fn check_output<'a>(out: &Path, inputs: impl IntoIterator<Item = &'a Path>) -> Result<()> {
    let refuse = |why: String| Err(PonteError::InvalidArgument(format!("{}: {why}", out.display())));
    if let Some(input) = inputs.into_iter().find(|input| is_same_file(input, out)) {
        return refuse(format!("the output would replace the input {}", input.display()));
    }
    if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("fig") || e.eq_ignore_ascii_case("ponte")) {
        return refuse("the output must not have the name of a design".into());
    }
    Ok(())
}

/// The same for a picture. A file that is there already is only replaced if it is a picture, too.
pub fn check_png_output<'a>(out: &Path, inputs: impl IntoIterator<Item = &'a Path>) -> Result<()> {
    check_kind(out, inputs, "a PNG picture", |start| start.starts_with(b"\x89PNG\r\n\x1a\n"))
}

pub fn check_svg_output<'a>(out: &Path, inputs: impl IntoIterator<Item = &'a Path>) -> Result<()> {
    check_kind(out, inputs, "an SVG picture", is_svg)
}

pub fn check_evidence_output<'a>(out: &Path, inputs: impl IntoIterator<Item = &'a Path>) -> Result<()> {
    check_kind(out, inputs, "a Chroma Evidence file", |start| {
        let start: Vec<u8> = start.iter().copied().filter(|b| !b.is_ascii_whitespace() && !b.is_ascii_digit()).collect();
        start.starts_with(b"{\"schemaVersion\":,\"source\":{")
    })
}

/// For any picture, video or font. Those are no text, apart from SVG.
pub fn check_media_output<'a>(out: &Path, inputs: impl IntoIterator<Item = &'a Path>) -> Result<()> {
    check_kind(out, inputs, "a picture or other media", |start| {
        is_svg(start) || std::str::from_utf8(start).is_err_and(|e| e.error_len().is_some()) || start.contains(&0)
    })
}

fn is_svg(start: &[u8]) -> bool {
    let start = String::from_utf8_lossy(start);
    let start = start.trim_start_matches('\u{feff}').trim_start();
    start.starts_with("<svg") || (["<?xml", "<!--", "<!DOCTYPE svg"].iter().any(|s| start.starts_with(s)) && start.contains("<svg"))
}

/// `is_same` gets the first bytes of the file that is there already.
fn check_kind<'a>(
    out: &Path,
    inputs: impl IntoIterator<Item = &'a Path>,
    kind: &str,
    is_same: impl Fn(&[u8]) -> bool,
) -> Result<()> {
    use std::io::Read;

    check_output(out, inputs)?;
    if let Some(folder) = out.parent().filter(|folder| !folder.as_os_str().is_empty() && !folder.is_dir()) {
        return Err(PonteError::InvalidArgument(format!("{}: there is no such folder", folder.display())));
    }
    let mut start = Vec::new();
    // Reading a pipe or a terminal, such as `/dev/stdout`, would wait forever. What cannot be opened
    // is not there, or fails when it is written.
    if fs::metadata(out).is_ok_and(|m| m.is_file()) && let Ok(file) = fs::File::open(out) {
        let _ = file.take(4096).read_to_end(&mut start);
    }
    if !start.is_empty() && !is_same(&start) {
        return Err(PonteError::InvalidArgument(format!("{}: this file is not {kind}, so it is not replaced", out.display())));
    }
    Ok(())
}

fn is_same_file(a: &Path, b: &Path) -> bool {
    a == b
        || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
        || matches!((fs::metadata(a), fs::metadata(b)), (Ok(a), Ok(b)) if is_same_inode(&a, &b))
}

#[cfg(unix)]
fn is_same_inode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    (a.dev(), a.ino()) == (b.dev(), b.ino())
}

#[cfg(not(unix))]
fn is_same_inode(_: &fs::Metadata, _: &fs::Metadata) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_output_never_replaces_a_design_or_something_else() {
        let dir = std::env::temp_dir().join(format!("ponte-output-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        let input = dir.join("design.bin");
        fs::write(&input, "design").unwrap();
        fs::hard_link(&input, dir.join("hard.svg")).unwrap();
        let mut outputs = vec![input.clone(), dir.join("sub/../design.bin"), dir.join("hard.svg")];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&input, dir.join("soft.svg")).unwrap();
            outputs.push(dir.join("soft.svg"));
        }
        outputs.extend(["other.fig", "work.PONTE"].map(|name| dir.join(name)));
        let inputs = [Path::new("other"), input.as_path()];
        for out in outputs {
            assert!(check_output(&out, inputs).is_err(), "{}", out.display());
            assert!(check_png_output(&out, inputs).is_err(), "{}", out.display());
        }

        assert!(check_png_output(&dir.join("lost/new.png"), inputs).is_err());
        assert!(check_png_output(Path::new("new.png"), inputs).is_ok());
        let out = dir.join("new.png");
        assert!(check_png_output(&out, inputs).is_ok());
        for (content, is_fine) in [(&b""[..], true), (b"\x89PNG\r\n\x1a\nabc", true), (b"\x89PNG", false), (b"export {}", false)] {
            fs::write(&out, content).unwrap();
            assert_eq!(check_png_output(&out, inputs).is_ok(), is_fine);
            assert!(check_output(&out, inputs).is_ok());
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_file_is_only_replaced_by_the_same_kind() {
        let out = std::env::temp_dir().join(format!("ponte-kinds-{}", std::process::id()));
        let png = b"\x89PNG\r\n\x1a\nabc";
        let evidence = b"{\n  \"schemaVersion\": 1,\n  \"source\": {\n";
        for (content, is_png, is_svg, is_evidence, is_media) in [
            (&b""[..], true, true, true, true),
            (png, true, false, false, true),
            (b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>", false, true, false, true),
            (b"\xef\xbb\xbf<?xml version=\"1.0\"?>\n<!-- a -->\n<svg/>", false, true, false, true),
            (b"<?xml version=\"1.0\"?><plist/>", false, false, false, false),
            (evidence, false, false, true, false),
            (b"{\"schemaVersion\": 1, \"components\": []}", false, false, false, false),
            (b"{\"name\": \"app\"}", false, false, false, false),
            (b"export const A = () => <svg/>;", false, false, false, false),
            ("Olá".as_bytes(), false, false, false, false),
            (b"\x00\x01\xff\xfe", false, false, false, true),
        ] {
            fs::write(&out, content).unwrap();
            let none = std::iter::empty;
            let found = [
                check_png_output(&out, none()), check_svg_output(&out, none()), check_evidence_output(&out, none()), check_media_output(&out, none()),
            ].map(|found| found.is_ok());
            assert_eq!(found, [is_png, is_svg, is_evidence, is_media], "{:?}", String::from_utf8_lossy(content));
        }
        fs::remove_file(&out).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_pipe_is_not_read() {
        let pipe = std::env::temp_dir().join(format!("ponte-pipe-{}", std::process::id()));
        let _ = fs::remove_file(&pipe);
        assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
        let (send, receive) = std::sync::mpsc::channel();
        let out = pipe.clone();
        std::thread::spawn(move || send.send(check_png_output(&out, [Path::new("design.fig")]).is_ok()));
        let is_ok = receive.recv_timeout(std::time::Duration::from_secs(5));
        fs::remove_file(&pipe).unwrap();
        assert_eq!(is_ok, Ok(true), "it waited for somebody to write to the pipe");
    }
}
