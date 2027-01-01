//! The language of the interface. English by default; the choice lives in PowerToys' own
//! `language.json`, so both programs share it. Each text is written in English and Spanish where it
//! is used; the other languages are tables in `assets/lang`, keyed by the English text, packed into
//! the program by `build.rs` and unpacked only when chosen.
use std::{collections::HashMap, path::Path, sync::{OnceLock, atomic::{AtomicU8, Ordering}}};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Lang { En, Es, Fr, De, It, Pt, Ja, Zh, Ru, Pl, Tr, Ko, Uk, Nl, Tw, Ar }

/// PowerToys' tag, the name in its own language, and the table.
pub const LANGS: [(Lang, &str, &str); 16] = [
    (Lang::En, "en-US", "English"),
    (Lang::Es, "es-ES", "Español"),
    (Lang::Fr, "fr-FR", "Français"),
    (Lang::De, "de-DE", "Deutsch"),
    (Lang::It, "it-IT", "Italiano"),
    (Lang::Pt, "pt-BR", "Português (Brasil)"),
    (Lang::Ja, "ja-JP", "日本語"),
    (Lang::Zh, "zh-CN", "简体中文"),
    (Lang::Ru, "ru-RU", "Русский"),
    (Lang::Pl, "pl-PL", "Polski"),
    (Lang::Tr, "tr-TR", "Türkçe"),
    (Lang::Ko, "ko-KR", "한국어"),
    (Lang::Uk, "uk-UA", "Українська"),
    (Lang::Nl, "nl-NL", "Nederlands"),
    (Lang::Tw, "zh-TW", "繁體中文"),
    (Lang::Ar, "ar-SA", "العربية"),
];

const PACKED: [&[u8]; 14] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/fr.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/de.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/it.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/pt.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/ja.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/zh.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/ru.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/pl.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/tr.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/ko.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/uk.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/nl.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/tw.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/ar.json.z")),
];

/// PowerToys' texts (`assets/strings`, taken from its resources), in the order of `LANGS`; only the
/// keys the code uses.
const RES_PACKED: [&[u8]; 16] = [
    include_bytes!(concat!(env!("OUT_DIR"), "/res-en.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-es.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-fr.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-de.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-it.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-pt.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-ja.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-zh.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-ru.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-pl.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-tr.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-ko.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-uk.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-nl.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-tw.json.z")),
    include_bytes!(concat!(env!("OUT_DIR"), "/res-ar.json.z")),
];
static RES_TABLES: [OnceLock<HashMap<String, &'static str>>; LANGS.len()] = [const { OnceLock::new() }; LANGS.len()];

fn res_table(lang: Lang) -> &'static HashMap<String, &'static str> {
    RES_TABLES[lang as usize].get_or_init(|| {
        let text = miniz_oxide::inflate::decompress_to_vec(RES_PACKED[lang as usize]).unwrap_or_default();
        let map: HashMap<String, String> = serde_json::from_slice(&text).unwrap_or_default();
        map.into_iter().map(|(k, v)| (k, &*Box::leak(v.into_boxed_str()))).collect()
    })
}

/// A text of PowerToys by the name of its resource, such as `"ColorPicker_EnableColorPicker.Header"`:
/// the same words PowerToys shows, in the chosen language, or else in English.
pub fn res(key: &str) -> &'static str {
    let lang = current();
    res_table(lang).get(key).or_else(|| res_table(Lang::En).get(key)).copied().unwrap_or("")
}

static CURRENT: AtomicU8 = AtomicU8::new(Lang::En as u8);
static TABLES: [OnceLock<HashMap<&'static str, &'static str>>; PACKED.len()] = [const { OnceLock::new() }; PACKED.len()];

pub fn current() -> Lang {
    LANGS[CURRENT.load(Ordering::Relaxed) as usize].0
}

pub fn set(lang: Lang) {
    CURRENT.store(lang as u8, Ordering::Relaxed);
}

/// Whether the interface goes from right to left.
pub fn rtl() -> bool {
    current() == Lang::Ar
}

/// The language of a PowerToys tag. An empty tag means Windows' own language.
pub fn of_tag(tag: &str) -> Lang {
    let tag = if tag.is_empty() { windows_tag() } else { tag.to_string() };
    let base = tag.split('-').next().unwrap_or("").to_ascii_lowercase();
    match base.as_str() {
        "es" => Lang::Es,
        "fr" => Lang::Fr,
        "de" => Lang::De,
        "it" => Lang::It,
        "pt" => Lang::Pt,
        "ja" => Lang::Ja,
        "ru" => Lang::Ru,
        "pl" => Lang::Pl,
        "tr" => Lang::Tr,
        "ko" => Lang::Ko,
        "uk" => Lang::Uk,
        "nl" => Lang::Nl,
        "ar" => Lang::Ar,
        "zh" if ["tw", "hant", "hk", "mo"].iter().any(|t| tag.to_ascii_lowercase().contains(t)) => Lang::Tw,
        "zh" => Lang::Zh,
        _ => Lang::En,
    }
}

#[cfg(windows)]
fn windows_tag() -> String {
    let mut buf = [0u16; 85];
    use windows::Win32::Globalization::{GetUserDefaultUILanguage, LCIDToLocaleName};
    // The language of Windows' own texts, not the one of dates and numbers.
    let n = unsafe { LCIDToLocaleName(GetUserDefaultUILanguage() as u32, Some(&mut buf), 0) } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)])
}
#[cfg(not(windows))]
fn windows_tag() -> String {
    String::new()
}

pub fn tag(lang: Lang) -> &'static str {
    LANGS[lang as usize].1
}

/// The tag saved in `language.json`; None if there is no file, which means English.
pub fn saved(root: &Path) -> Option<String> {
    let text = std::fs::read_to_string(root.join("language.json")).ok()?;
    let v: serde_json::Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    Some(v["LanguageTag"].as_str().unwrap_or("").to_string())
}

/// Reads the choice. Returns whether the language changed.
pub fn load(root: &Path) -> bool {
    let lang = saved(root).map_or(Lang::En, |t| of_tag(&t));
    let changed = lang != current();
    set(lang);
    changed
}

/// Saves the choice as PowerToys does; an empty tag follows Windows.
pub fn save(root: &Path, tag: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(root)?;
    std::fs::write(root.join("language.json"), serde_json::json!({ "LanguageTag": tag }).to_string())
}

fn table(lang: Lang) -> &'static HashMap<&'static str, &'static str> {
    let i = lang as usize - 2;
    TABLES[i].get_or_init(|| {
        let text = miniz_oxide::inflate::decompress_to_vec(PACKED[i]).unwrap_or_default();
        let map: HashMap<String, String> = serde_json::from_slice(&text).unwrap_or_default();
        map.into_iter().map(|(k, v)| (&*Box::leak(k.into_boxed_str()), &*Box::leak(v.into_boxed_str()))).collect()
    })
}

/// A text of the interface, written in English and Spanish.
pub fn tr(en: &'static str, es: &'static str) -> &'static str {
    match current() {
        Lang::En => en,
        Lang::Es => es,
        lang => table(lang).get(en).copied().unwrap_or(en),
    }
}

#[cfg(test)]
#[path = "res_keys.rs"]
mod res_keys;

/// The code without the items marked `#[cfg(test)]`: their texts are samples, not the interface.
#[cfg(test)]
fn strip_tests(source: &str) -> String {
    let mut out = String::new();
    let mut rest = source;
    while let Some(at) = rest.find("#[cfg(test)]") {
        out.push_str(&rest[..at]);
        let item = &rest[at..];
        let b = item.as_bytes();
        // Up to the `;` of `mod x;`, or to the brace that closes the first block.
        let (mut depth, mut i, mut in_str) = (0i32, 0, false);
        let end = loop {
            if i >= b.len() {
                break b.len();
            }
            match b[i] {
                b'\\' if in_str => i += 1,
                b'"' => in_str = !in_str,
                b'{' if !in_str => depth += 1,
                b'}' if !in_str => {
                    depth -= 1;
                    if depth == 0 {
                        break i + 1;
                    }
                }
                b';' if !in_str && depth == 0 => break i + 1,
                _ => {}
            }
            i += 1;
        };
        rest = &item[end..];
    }
    out.push_str(rest);
    out
}

/// Every pair of texts written in the code, as `tr` receives them: two string literals followed by
/// a closing parenthesis, in `tr("…", "…")`, `("…", "…")` and the helpers of the settings pages.
#[cfg(test)]
pub fn pairs_in(source: &str) -> Vec<(String, String)> {
    #[derive(PartialEq)]
    enum Tok { Str(String), P(char), Other }
    let source = &strip_tests(source);
    let c: Vec<char> = source.chars().collect();
    let mut toks = vec![];
    let mut i = 0;
    while i < c.len() {
        match c[i] {
            '/' if c.get(i + 1) == Some(&'/') => while i < c.len() && c[i] != '\n' { i += 1 },
            '/' if c.get(i + 1) == Some(&'*') => {
                i += 2;
                while i + 1 < c.len() && !(c[i] == '*' && c[i + 1] == '/') { i += 1 }
                i += 2;
            }
            'r' if (c.get(i + 1) == Some(&'"') || c.get(i + 1) == Some(&'#')) && !c.get(i.wrapping_sub(1)).is_some_and(|p| p.is_alphanumeric() || *p == '_') => {
                let mut j = i + 1;
                let mut hashes = 0;
                while c.get(j) == Some(&'#') { hashes += 1; j += 1 }
                if c.get(j) != Some(&'"') { i += 1; continue }
                let start = j + 1;
                let end_mark: Vec<char> = std::iter::once('"').chain(std::iter::repeat_n('#', hashes)).collect();
                let mut k = start;
                while k < c.len() && c[k..].iter().take(end_mark.len()).ne(end_mark.iter()) { k += 1 }
                toks.push(Tok::Other);
                i = k + end_mark.len();
            }
            '"' => {
                let mut s = String::new();
                i += 1;
                while i < c.len() && c[i] != '"' {
                    if c[i] == '\\' {
                        i += 1;
                        match c[i] {
                            'n' => s.push('\n'),
                            't' => s.push('\t'),
                            'r' => s.push('\r'),
                            '0' => s.push('\0'),
                            'u' => {
                                let close = (i..c.len()).find(|&k| c[k] == '}').unwrap();
                                let hex: String = c[i + 2..close].iter().collect();
                                s.push(char::from_u32(u32::from_str_radix(&hex, 16).unwrap()).unwrap());
                                i = close;
                            }
                            '\n' => {
                                while c.get(i + 1).is_some_and(|c| c.is_whitespace()) { i += 1 }
                            }
                            other => s.push(other),
                        }
                    } else {
                        s.push(c[i]);
                    }
                    i += 1;
                }
                i += 1;
                toks.push(Tok::Str(s));
            }
            '\'' => {
                // A character, or a lifetime.
                if c.get(i + 1) == Some(&'\\') {
                    i += 2;
                    while i < c.len() && c[i] != '\'' { i += 1 }
                    i += 1;
                } else if c.get(i + 2) == Some(&'\'') {
                    i += 3;
                } else {
                    i += 1;
                }
                toks.push(Tok::Other);
            }
            ch if ch.is_whitespace() => i += 1,
            ch @ (',' | ')') => {
                // The comma that ends a list of arguments in several lines says nothing.
                if ch == ')' && toks.last() == Some(&Tok::P(',')) {
                    toks.pop();
                }
                toks.push(Tok::P(ch));
                i += 1;
            }
            _ => {
                toks.push(Tok::Other);
                i += 1;
            }
        }
    }
    let mut out = vec![];
    for w in toks.windows(4) {
        if let [Tok::Str(a), Tok::P(','), Tok::Str(b), Tok::P(')')] = w
            && !a.is_empty()
        {
            out.push((a.clone(), b.clone()));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// Leaves out pairs that are not texts of the interface: symbols, names of metadata and keys.
    fn is_text(en: &str, es: &str) -> bool {
        let constant = en.len() > 1 && en.chars().all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()) && (en.contains('_') || es.contains(':'));
        // Names of properties, colors of the settings and registry types: one word that is code.
        let camel = en.as_bytes().windows(2).any(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase());
        // The point or colon that ends a word is not code: "On.", "Entries:".
        let word = en.trim_end_matches(['.', ':']);
        let code = !en.contains(' ') && (en.starts_with('=') || word.contains(['_', ':', '<', '.']) || camel || es.starts_with("REG_") || (en.contains('-') && !en.chars().any(|c| c.is_ascii_uppercase())));
        en.chars().any(char::is_alphabetic) && !constant && !code && !en.starts_with("HKEY_")
    }

    fn all_pairs() -> BTreeMap<String, String> {
        fn walk(dir: &Path, out: &mut BTreeMap<String, String>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && p.file_name().is_some_and(|n| n != "tests.rs" && n != "lang.rs") {
                    for (en, es) in pairs_in(&std::fs::read_to_string(&p).unwrap()) {
                        // Arguments of `only_word`: a property's value and the word it must have.
                        if [("Bezelled", "Custom"), ("Off", "FixedHours"), ("Off", "SunsetToSunrise")].contains(&(en.as_str(), es.as_str())) {
                            continue;
                        }
                        // Words that only change gender in Spanish.
                        if ["Active", "All", "Custom", "Default", "JPEG quality", "Ctrl", "Shift", "None"].contains(&en.as_str()) && out.contains_key(&en) {
                            continue;
                        }
                        if is_text(&en, &es) && let Some(old) = out.insert(en.clone(), es.clone()) && old != es {
                            // One English text has one translation in each table.
                            out.insert(format!("\0two meanings: {en:?} = {old:?} or {es:?}"), String::new());
                        }
                    }
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/src")), &mut out);
        let two: Vec<_> = out.keys().filter(|k| k.starts_with('\0')).collect();
        assert!(two.is_empty(), "give one of them other words: {two:#?}");
        out
    }

    #[test]
    fn finds_the_pairs() {
        let src = "let a = tr(\"Hi \\\"you\\\"\", \"Hola\"); // tr(\"no\", \"no\")\nconst X: Text = (\"A\\u{2192}\", \"B\"); f('\"', r\"x\", \"y\"); g(\"k\", 1, \"Up\", \"Arriba\",\n)";
        assert_eq!(pairs_in(src), [("Hi \"you\"".into(), "Hola".into()), ("A\u{2192}".into(), "B".into()), ("Up".into(), "Arriba".into())]);
    }

    #[test]
    fn finds_the_keys() {
        let src = "// res(\"no\")\nlet a = res(\"A.Header\"); lang::res(\n    \"B\"); pres(\"no\"); res(key);";
        assert_eq!(res_keys::keys_in(src), ["A.Header", "B"]);
    }

    #[test]
    fn every_key_used_is_in_powertoys_english() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let used = res_keys::used(root);
        let text = std::fs::read_to_string(root.join("assets/strings/en.json")).unwrap();
        let en: HashMap<String, String> = serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap();
        let missing: Vec<_> = used.iter().filter(|k| !en.contains_key(*k)).collect();
        assert!(missing.is_empty(), "not in assets/strings/en.json: {missing:#?}");
        let packed: BTreeSet<&String> = res_table(Lang::En).keys().collect();
        assert_eq!(packed, used.iter().collect(), "build again");
    }

    #[test]
    fn tags() {
        assert_eq!((of_tag("es-MX"), of_tag("pt-PT"), of_tag("zh-Hant-TW"), of_tag("zh-CN"), of_tag("ar-SA"), of_tag("ru-RU")), (Lang::Es, Lang::Pt, Lang::Tw, Lang::Zh, Lang::Ar, Lang::Ru));
    }

    /// Writes `target/lang/<code>.missing.json` with the texts each table lacks, for translating.
    #[test]
    fn every_language_has_every_text() {
        let pairs = all_pairs();
        assert!(pairs.len() > 500, "{}", pairs.len());
        let dir = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/target/lang"));
        std::fs::create_dir_all(dir).unwrap();
        let mut problems = vec![];
        for (i, code) in ["fr", "de", "it", "pt", "ja", "zh", "ru", "pl", "tr", "ko", "uk", "nl", "tw", "ar"].iter().enumerate() {
            let path = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/lang")).join(format!("{code}.json"));
            let table: BTreeMap<String, String> = std::fs::read_to_string(&path).ok().map(|t| serde_json::from_str(&t).unwrap()).unwrap_or_default();
            let missing: BTreeMap<&String, &String> = pairs.iter().filter(|(en, _)| !table.contains_key(*en)).collect();
            let stale: BTreeSet<&String> = table.keys().filter(|k| !pairs.contains_key(*k)).collect();
            let packed: HashMap<String, String> = serde_json::from_slice(&miniz_oxide::inflate::decompress_to_vec(PACKED[i]).unwrap()).unwrap();
            assert_eq!(packed.len(), table.len(), "{code}: build again");
            std::fs::write(dir.join(format!("{code}.missing.json")), serde_json::to_string_pretty(&missing).unwrap()).unwrap();
            if !missing.is_empty() || !stale.is_empty() {
                problems.push(format!("{code}: {} missing, stale {stale:?}", missing.len()));
            }
        }
        assert!(problems.is_empty(), "{problems:#?}");
    }
}
