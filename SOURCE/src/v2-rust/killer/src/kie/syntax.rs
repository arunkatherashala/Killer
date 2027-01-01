//! Killer infrastructure syntax -> K-IR lowering (v0.2 surface).
//! ```text
//! system "kore-platform" {
//!   resource aws.s3.bucket lake {
//!     bucket_name = "kore-lake"
//!     versioning = true
//!     protected = true
//!     tags = { env = "prod" }
//!   }
//!   resource mock.queue jobs { retention = 7 depends_on = ["aws.s3.bucket.lake"] }
//! }
//! ```
//! Separate from compiler IR: declarations lower into typed K-IR only.
use super::ir::{Resource, System, Value};
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Ident(String),
    Str(String),
    Int(i64),
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Eq,
    Comma,
}
fn lex(src: &str) -> Result<Vec<Tok>, String> {
    let b: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < b.len() {
        let c = b[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c == '#' {
            while i < b.len() && b[i] != '\n' {
                i += 1;
            }
            continue;
        }
        match c {
            '{' => {
                out.push(Tok::LBrace);
                i += 1;
            }
            '}' => {
                out.push(Tok::RBrace);
                i += 1;
            }
            '[' => {
                out.push(Tok::LBracket);
                i += 1;
            }
            ']' => {
                out.push(Tok::RBracket);
                i += 1;
            }
            '=' => {
                out.push(Tok::Eq);
                i += 1;
            }
            ',' => {
                out.push(Tok::Comma);
                i += 1;
            }
            '"' => {
                i += 1;
                let mut s = String::new();
                while i < b.len() && b[i] != '"' {
                    if b[i] == '\\' {
                        i += 1;
                    }
                    if i < b.len() {
                        s.push(b[i]);
                        i += 1;
                    }
                }
                if i >= b.len() {
                    return Err("unterminated string".into());
                }
                i += 1;
                out.push(Tok::Str(s));
            }
            '-' | '0'..='9' => {
                let start = i;
                if c == '-' {
                    i += 1;
                }
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                let s: String = b[start..i].iter().collect();
                out.push(Tok::Int(s.parse().map_err(|_| format!("bad int {}", s))?));
            }
            _ if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < b.len() && (b[i].is_alphanumeric() || b[i] == '_' || b[i] == '.' || b[i] == '-') {
                    i += 1;
                }
                out.push(Tok::Ident(b[start..i].iter().collect()));
            }
            _ => return Err(format!("unexpected character {:?}", c)),
        }
    }
    Ok(out)
}
struct P {
    toks: Vec<Tok>,
    pos: usize,
}
impl P {
    fn next(&mut self) -> Result<Tok, String> {
        let t = self.toks.get(self.pos).cloned().ok_or("unexpected end")?;
        self.pos += 1;
        Ok(t)
    }
    fn eat(&mut self, t: &Tok) -> Result<(), String> {
        let got = self.next()?;
        if &got == t {
            Ok(())
        } else {
            Err(format!("expected {:?}, got {:?}", t, got))
        }
    }
    fn ident(&mut self) -> Result<String, String> {
        match self.next()? {
            Tok::Ident(s) => Ok(s),
            t => Err(format!("expected identifier, got {:?}", t)),
        }
    }
    fn value(&mut self) -> Result<Value, String> {
        match self.next()? {
            Tok::Str(s) => Ok(Value::Str(s)),
            Tok::Int(n) => Ok(Value::Int(n)),
            Tok::Ident(s) if s == "true" => Ok(Value::Bool(true)),
            Tok::Ident(s) if s == "false" => Ok(Value::Bool(false)),
            Tok::LBracket => {
                let mut items = Vec::new();
                loop {
                    if self.toks.get(self.pos) == Some(&Tok::RBracket) {
                        self.pos += 1;
                        break;
                    }
                    items.push(self.value()?);
                    if self.toks.get(self.pos) == Some(&Tok::Comma) {
                        self.pos += 1;
                    }
                }
                Ok(Value::List(items))
            }
            Tok::LBrace => {
                let mut map = BTreeMap::new();
                loop {
                    if self.toks.get(self.pos) == Some(&Tok::RBrace) {
                        self.pos += 1;
                        break;
                    }
                    let k = self.ident()?;
                    self.eat(&Tok::Eq)?;
                    let v = self.value()?;
                    if map.insert(k.clone(), v).is_some() {
                        return Err(format!("duplicate key {}", k));
                    }
                    if self.toks.get(self.pos) == Some(&Tok::Comma) {
                        self.pos += 1;
                    }
                }
                Ok(Value::Map(map))
            }
            t => Err(format!("expected value, got {:?}", t)),
        }
    }
}
/// Parse a `system` block and lower it to typed K-IR.
pub fn parse_system(src: &str) -> Result<System, String> {
    let mut p = P {
        toks: lex(src)?,
        pos: 0,
    };
    if p.ident()? != "system" {
        return Err("expected `system`".into());
    }
    let name = match p.next()? {
        Tok::Str(s) => s,
        Tok::Ident(s) => s,
        t => return Err(format!("expected system name, got {:?}", t)),
    };
    p.eat(&Tok::LBrace)?;
    let mut system = System::new(&name);
    loop {
        match p.toks.get(p.pos) {
            Some(Tok::RBrace) => {
                p.pos += 1;
                break;
            }
            None => return Err("unterminated system block".into()),
            _ => {}
        }
        if p.ident()? != "resource" {
            return Err("expected `resource`".into());
        }
        let rtype = p.ident()?;
        let rname = p.ident()?;
        p.eat(&Tok::LBrace)?;
        let mut r = Resource::new(&rtype, &rname);
        loop {
            if p.toks.get(p.pos) == Some(&Tok::RBrace) {
                p.pos += 1;
                break;
            }
            let key = p.ident()?;
            p.eat(&Tok::Eq)?;
            let v = p.value()?;
            match (key.as_str(), v) {
                ("protected", Value::Bool(true)) => r.protected = true,
                ("protected", _) => {}
                ("depends_on", Value::List(items)) => {
                    for it in items {
                        match it {
                            Value::Str(s) => {
                                r.depends_on.insert(s);
                            }
                            _ => return Err("depends_on must be list of strings".into()),
                        }
                    }
                }
                (_, v) => {
                    if r.props.insert(key.clone(), v).is_some() {
                        return Err(format!("duplicate prop {} on {}", key, r.id));
                    }
                }
            }
            if p.toks.get(p.pos) == Some(&Tok::Comma) {
                p.pos += 1;
            }
        }
        system.add(r).map_err(|e| e.to_string())?;
    }
    if p.pos != p.toks.len() {
        return Err("trailing tokens after system block".into());
    }
    system.validate().map_err(|e| e.to_string())?;
    Ok(system)
}
