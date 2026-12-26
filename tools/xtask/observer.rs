//! Preserve token boundaries and punctuation spacing. Only spans and hygiene are omitted.
//! Abort the compiler if an observation is missing its destination or cannot be saved.
extern crate proc_macro;
use proc_macro::{TokenStream, TokenTree};
use std::{
    env,
    fmt::Write,
    fs::{self, OpenOptions},
    path::PathBuf,
};

fn parse_name(a: TokenStream) -> String {
    let mut it = a.into_iter();
    let id = match (it.next(), it.next()) {
        (Some(TokenTree::Ident(i)), None) => i.to_string(),
        (Some(TokenTree::Literal(l)), None) => l.to_string(),
        _ => panic!("observe attr requires a single safe name"),
    };
    assert!(
        !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
        "invalid observe attr name {id}"
    );
    id
}

fn visit(s: TokenStream, dst: &mut String) {
    for tok in s {
        match tok {
            TokenTree::Group(g) => {
                write!(dst, "{:?}[", g.delimiter()).unwrap();
                visit(g.stream(), dst);
                dst.push(']');
            }
            TokenTree::Punct(p) => write!(dst, "P{}{:?};", p.as_char(), p.spacing()).unwrap(),
            TokenTree::Ident(i) => write!(dst, "I{i};").unwrap(),
            TokenTree::Literal(l) => {
                let lit = l.to_string();
                write!(dst, "L{}:{lit};", lit.len()).unwrap();
            }
        }
    }
}

#[proc_macro_attribute]
pub fn observe(a: TokenStream, t: TokenStream) -> TokenStream {
    let dir = PathBuf::from(env::var_os("OBSERVED").expect("OBSERVED env var missing"));
    assert!(!dir.as_os_str().is_empty(), "OBSERVED env var empty");
    let id = parse_name(a);
    let mut out = String::new();
    visit(t.clone(), &mut out);
    let (prefix, p0, p1) = (format!("{id}-"), format!("{id}-0"), format!("{id}-1"));
    let mut saw_zero = false;
    for entry in fs::read_dir(&dir).expect("failed to read OBSERVED dir") {
        let entry = entry.expect("failed to read OBSERVED entry");
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(prefix.as_bytes()) {
            assert!(
                name.as_encoded_bytes() == p0.as_bytes()
                    && entry.file_type().expect("stat failed").is_file(),
                "unexpected collision or extra file for {id}"
            );
            saw_zero = true;
        }
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(if saw_zero { &p1 } else { &p0 }))
        .expect("create_new failed");
    std::io::Write::write_all(&mut file, out.as_bytes()).expect("write OBSERVED failed");
    t
}
