// Which of PowerToys' texts the program uses: `build.rs` packs only those, and a test of `lang`
// checks that they exist. Both include this file.
use std::{collections::BTreeSet, fs, path::Path};

/// The literals passed to `res` in a source, leaving out the lines that are comments.
pub fn keys_in(source: &str) -> Vec<String> {
    let code: Vec<&str> = source.lines().filter(|l| !l.trim_start().starts_with("//")).collect();
    let code = code.join("\n");
    code.match_indices("res(")
        // Not the end of another name, such as `pres(`, nor the start of a string, as above.
        .filter(|(at, _)| !code[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '"'))
        .filter_map(|(at, call)| code[at + call.len()..].trim_start().strip_prefix('"'))
        .filter_map(|rest| rest.split_once('"'))
        .map(|(key, _)| key.to_string())
        .collect()
}

/// The keys used by the sources under `root/src`, and those listed in `assets/strings/keep.txt`
/// for being built at run time.
pub fn used(root: &Path) -> BTreeSet<String> {
    fn walk(dir: &Path, out: &mut BTreeSet<String>) {
        for e in fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.extend(keys_in(&fs::read_to_string(&p).unwrap()));
            }
        }
    }
    let kept = fs::read_to_string(root.join("assets/strings/keep.txt")).unwrap_or_default();
    let mut out: BTreeSet<String> = kept.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with('#')).map(String::from).collect();
    walk(&root.join("src"), &mut out);
    out
}
