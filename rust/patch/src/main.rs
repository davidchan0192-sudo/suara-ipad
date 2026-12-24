//! Turns a checkout of TracePort into Suara: applies ios/edits.txt and copies in the new files.
//! suara-patch <traceport folder> <suara/ios folder> <suara.h>
//!
//! Every edit names the exact text it replaces and must find it exactly as often as it says, so a
//! different TracePort version stops the build instead of producing a half-changed app.
use std::fs;
use std::path::Path;

struct Edit {
    file: String,
    times: usize,
    old: String,
    new: String,
    line: usize,
}

/// `@@ path` or `@@ path xN`, the old text, `====`, the new text, `@end`.
fn parse(text: &str) -> Vec<Edit> {
    let mut out = vec![];
    let mut lines = text.lines().enumerate();
    while let Some((i, l)) = lines.next() {
        let Some(head) = l.strip_prefix("@@ ") else {
            assert!(l.trim().is_empty() || l.starts_with('#'), "edits.txt:{}: stray text", i + 1);
            continue;
        };
        let (file, times) = match head.rsplit_once(" x") {
            Some((f, n)) => (f, n.parse().unwrap_or_else(|_| panic!("edits.txt:{}: bad count", i + 1))),
            None => (head, 1),
        };
        let mut block = |end: &str| {
            let mut v = vec![];
            loop {
                let (_, l) = lines.next().unwrap_or_else(|| panic!("edits.txt:{}: no {end}", i + 1));
                if l == end {
                    return v.join("\n");
                }
                v.push(l);
            }
        };
        let (old, new) = (block("===="), block("@end"));
        assert!(!old.is_empty(), "edits.txt:{}: nothing to replace", i + 1);
        out.push(Edit { file: file.into(), times, old, new, line: i + 1 });
    }
    out
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    assert_eq!(a.len(), 4, "usage: suara-patch <traceport> <suara/ios> <suara.h>");
    let (tp, ios) = (Path::new(&a[1]), Path::new(&a[2]));
    let edits = parse(&fs::read_to_string(ios.join("edits.txt")).expect("edits.txt").replace("\r\n", "\n"));
    let mut bad = 0;
    for e in &edits {
        let p = tp.join(&e.file);
        let text = fs::read_to_string(&p).unwrap_or_else(|x| panic!("{}: {x}", e.file)).replace("\r\n", "\n");
        let found = text.matches(&e.old).count();
        if found != e.times {
            eprintln!("edits.txt:{}: {}: expected {} match(es), found {found}", e.line, e.file, e.times);
            bad += 1;
            continue;
        }
        fs::write(&p, text.replace(&e.old, &e.new)).unwrap();
    }
    assert_eq!(bad, 0, "{bad} edit(s) did not fit this TracePort version");

    let lib = tp.join("libs/suara");
    fs::create_dir_all(&lib).unwrap();
    let icons = tp.join("Limelight/Images.xcassets/AppIcon.appiconset");
    fs::write(
        icons.join("Contents.json"),
        r#"{"images":[{"idiom":"universal","platform":"ios","size":"1024x1024","filename":"suara.png"}],"info":{"version":1,"author":"xcode"}}"#,
    )
    .unwrap();
    for (from, to) in [
        (ios.join("SuaraBridge.h"), tp.join("Limelight/Input/SuaraBridge.h")),
        (ios.join("SuaraBridge.m"), tp.join("Limelight/Input/SuaraBridge.m")),
        (ios.join("icon.png"), icons.join("suara.png")),
        (a[3].clone().into(), lib.join("suara.h")),
    ] {
        fs::copy(&from, &to).unwrap_or_else(|x| panic!("{} -> {}: {x}", from.display(), to.display()));
    }
    fs::write(tp.join("Local.xcconfig"), "LOCAL_DEVELOPMENT_TEAM =\n").unwrap();
    println!("{} edits applied", edits.len());
}
