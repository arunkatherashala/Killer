//! Killer language integration for ClickNMix Studio.
//!
//! the owner's dream: Studio is built *with his own language, Killer* — and
//! Killer grows stronger because Studio needs it. No compromise: where
//! Killer needs new features, we fix Killer (see README "Killer
//! improvement list") instead of designing around limitations.
//!
//! This crate defines the Studio API in Killer syntax and executes it.
//! Today it contains a focused interpreter for the Killer-syntax subset
//! Studio scripts use (variables, strings, numbers, function/method
//! calls, brace blocks, comments). The integration boundary is the
//! [`StudioApi`] trait + [`MoviePlan`]: when the real Killer VM is linked
//! as a crate, it registers the same native functions (`studio.*`,
//! `hero.*`) and produces the same `MoviePlan` — scripts do not change.

pub mod commands;
pub(crate) mod audio;
pub mod content;
mod emitter;
#[cfg(feature = "evaluation")]
pub mod evaluation;
mod host;
mod parts;
pub mod stdlib;
pub mod rigging;
pub mod stage;
pub mod timeline;
pub mod world;

use std::collections::HashMap;
use std::fmt;

use content::{find_clip, watermelon_superhero};
use killer_core::animation::{Clip, Key, Track};
use killer_core::math::{Quat, Vec3};
use killer_core::animation::{AnimState, StateMachine};
use killer_core::facial::FacialController;
use killer_core::rig::{ik_pose, Rig};
use killer_core::framework::CharacterConfig;
use killer_core::scene::{Color, Material, Mesh, Node, Scene};
use killer_core::vfx::Emitter;
use killer_core::camera::{CameraKey, CameraPath};
pub use content::backdrop_scene;
pub use host::{run_hosted, Host};
pub use parts::PartRef;

// ---------------------------------------------------------------- plan

/// One shot in the movie timeline, produced by a Killer script.
#[derive(Clone, Debug, PartialEq)]
pub struct Segment {
    /// Character performing the main clip.
    pub hero: String,
    pub clip: String,
    /// Extra simultaneous performances (team poses): (hero, clip).
    pub also: Vec<(String, String)>,
    /// Camera look-at target (x, y) for cinematic focus.
    pub camera_target: (f32, f32),
    pub seconds: f32,
    /// Camera orbit angle (radians) at segment start / end.
    pub camera_from: f32,
    pub camera_to: f32,
    pub camera_radius: f32,
    pub caption: Option<String>,
    /// Studio backdrop for this shot ("purple"/"green"/"yellow"/"red"/
    /// "team"/"magic_forest").
    pub background: String,
}

/// A hero poster rendered after the movie: one hero (or the whole team
/// when `hero` is None), posed in a clip, on a studio backdrop.
#[derive(Clone, Debug, PartialEq)]
pub struct PosterDef {
    pub file: String,
    pub hero: Option<String>,
    pub clip: String,
    /// Extra posed characters (face-off posters): (hero, clip).
    pub also: Vec<(String, String)>,
    pub background: String,
    /// Parts hidden for this poster (e.g. sunglasses off).
    pub hidden: Vec<String>,
    pub width: u32,
    pub height: u32,
}

/// A character defined in Killer code, with its own animation clips.
#[derive(Clone, Debug)]
pub struct CharacterDef {
    pub name: String,
    pub node: Node,
    pub clips: HashMap<String, Clip>,
    /// Killer 2.0 skeletal rig (bones + skin bindings).
    pub rig: Rig,
    pub expression: String,
    /// Facial blendshape channels + gaze (hero.blendshape/gaze/expression).
    pub facial: FacialController,
    /// Animation state machine (hero.state(...) validated transitions).
    pub state_machine: StateMachine,
    /// Shared-framework configuration (hero.config(...) in Killer).
    pub config: CharacterConfig,
}

#[derive(Clone, Debug)]
pub struct MoviePlan {
    pub title: String,
    pub environment: String,
    pub hero: String,
    pub segments: Vec<Segment>,
    pub output_dir: String,
    pub frames: u32,
    /// All characters defined in Killer code (killer/characters/*.killer).
    pub characters: Vec<CharacterDef>,
    /// Legacy poster frame: (file name, time in seconds).
    pub poster: Option<(String, f32)>,
    /// Hero posters via studio.hero_poster(...) / studio.team_poster(...).
    pub posters: Vec<PosterDef>,
    /// Timeline VFX (studio.vfx / hero.vfx): rendered in frames/posters.
    pub vfx: Vec<VfxDef>,
    /// Physics: gravity scale (studio.physics(gravity)).
    pub gravity: f32,
    pub debris: Vec<DebrisDef>,
    pub cloths: Vec<ClothDef>,
    /// Cinematic camera path (studio.camera_key(...)); overrides
    /// per-segment orbit when present.
    pub camera_path: Option<CameraPath>,
    pub shakes: Vec<ShakeDef>,
    pub composite: CompositeDef,
    /// Default lens for segments without a camera path.
    pub lens_mm: f32,
    pub aperture: f32,
    /// Nodes, lights and cameras placed one by one (see [`stage`]).
    pub stage: stage::StageDef,
    /// Hand-held camera wander: amount and seed (studio.handheld).
    pub handheld: (f32, u64),
    /// Measures of simulated capes (studio.cape_shape).
    pub cape: CapeShape,
}

/// A hanging cape; `at` is its top centre, seen from the character.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CapeShape {
    pub width: f32,
    pub height: f32,
    pub columns: u32,
    pub rows: u32,
    pub at: Vec3,
}

/// Destruction debris burst on the timeline (physics engine).
#[derive(Clone, Debug, PartialEq)]
pub struct DebrisDef {
    pub origin: Vec3,
    pub count: usize,
    pub seed: u64,
    pub power: f32,
    pub start: f32,
    pub color: String,
}

/// Cloth cape simulation for one hero (physics engine).
#[derive(Clone, Debug, PartialEq)]
pub struct ClothDef {
    pub hero: String,
    pub wind: Vec3,
    pub color: String,
}

/// Camera shake event (impact) on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct ShakeDef {
    pub time: f32,
    pub amplitude: f32,
    pub seed: u64,
}

/// Compositor settings from Killer (studio.composite(...)).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompositeDef {
    pub bloom: f32,
    pub glare: f32,
    pub fog: f32,
    pub grain: f32,
    pub temperature: f32,
    pub saturation: f32,
}

impl Default for CompositeDef {
    fn default() -> Self {
        Self { bloom: 0.55, glare: 0.25, fog: 0.0, grain: 0.0,
               temperature: 0.05, saturation: 1.0 }
    }
}

/// One particle-VFX instance on the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct VfxDef {
    pub preset: String,
    pub hero: Option<String>,
    pub origin: Vec3,
    pub seed: u64,
    pub start: f32,
    pub duration: f32,
}

impl Default for MoviePlan {
    fn default() -> Self {
        Self {
            title: "ClickNMix Movie".into(),
            environment: "magic_forest".into(),
            hero: "watermelon".into(),
            segments: Vec::new(),
            output_dir: "output".into(),
            frames: 90,
            characters: Vec::new(),
            poster: None,
            posters: Vec::new(),
            vfx: Vec::new(),
            gravity: 9.8,
            debris: Vec::new(),
            cloths: Vec::new(),
            camera_path: None,
            shakes: Vec::new(),
            composite: CompositeDef::default(),
            lens_mm: 35.0,
            aperture: 0.35,
            stage: stage::StageDef::default(),
            handheld: (0.0, 0),
            cape: CapeShape::default(),
        }
    }
}

impl MoviePlan {
    pub fn total_seconds(&self) -> f32 {
        self.segments.iter().map(|s| s.seconds).sum()
    }

    /// Builds the scene for this plan (environment + hero).
    pub fn build_scene(&self) -> Scene {
        self.build_scene_on(&self.environment)
    }

    /// Scene on a named backdrop: studio gradients for hero shots,
    /// magic forest for story scenes.
    pub fn build_scene_on(&self, background: &str) -> Scene {
        let mut scene = backdrop_scene(background);
        if self.characters.is_empty() {
            if self.hero == "watermelon" {
                scene.root.children.push(watermelon_superhero());
            }
        } else {
            for character in &self.characters {
                scene.root.children.push(character.node.clone());
            }
        }
        for vfx in &self.vfx {
            let origin = match &vfx.hero {
                Some(hero) => {
                    let base = self.character(hero)
                        .map(|c| c.node.transform.position).unwrap_or(Vec3::ZERO);
                    base + vfx.origin
                }
                None => vfx.origin,
            };
            if let Ok(node) = content::effect_node(&vfx.preset, vfx.seed,
                                             vfx.duration * 0.62, origin) {
                scene.root.children.push(node);
            }
        }
        scene
    }

    pub fn character(&self, name: &str) -> Option<&CharacterDef> {
        self.characters.iter().find(|c| c.name == name)
    }
    pub fn character_mut(&mut self, name: &str) -> Option<&mut CharacterDef> {
        self.characters.iter_mut().find(|c| c.name == name)
    }

    /// Clip for one character: Killer-defined first, stdlib second.
    pub fn clip_for(&self, hero: &str, name: &str) -> Option<Clip> {
        let key = name.to_lowercase().replace([' ', '-'], "_");
        self.character(hero)
            .and_then(|c| c.clips.get(&key).cloned())
            .or_else(|| find_clip(&key))
    }

    /// Any character's clip with this name, else stdlib.
    pub fn clip(&self, name: &str) -> Option<Clip> {
        let key = name.to_lowercase().replace([' ', '-'], "_");
        self.characters
            .iter()
            .find_map(|c| c.clips.get(&key).cloned())
            .or_else(|| find_clip(&key))
    }

    /// (segment index, local clip time 0..duration) for a global time.
    pub fn locate(&self, global_t: f32) -> Option<(usize, f32)> {
        let mut acc = 0.0;
        for (i, seg) in self.segments.iter().enumerate() {
            if global_t < acc + seg.seconds || i + 1 == self.segments.len() {
                let clip_dur = self.clip_for(&seg.hero, &seg.clip).map(|c| c.duration).unwrap_or(1.0);
                let local = (global_t - acc).max(0.0);
                // Loop the clip inside a longer segment.
                return Some((i, local % clip_dur));
            }
            acc += seg.seconds;
        }
        None
    }
}

// ---------------------------------------------------------------- errors

#[derive(Debug, Clone, PartialEq)]
pub struct ScriptError(pub String);

impl fmt::Display for ScriptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Killer script error: {}", self.0)
    }
}
impl std::error::Error for ScriptError {}

type Result<T> = std::result::Result<T, ScriptError>;

// ---------------------------------------------------------------- lexer

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Ident(String),
    Str(String),
    Num(f64),
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    Equals,
    Semicolon,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    /// `<`, `<=`, `>`, `>=`, `==` or `!=`.
    Compare(&'static str),
}

/// Tokens and, for each token, the source line it starts on.
fn lex(src: &str) -> Result<(Vec<Token>, Vec<u32>)> {
    let chars: Vec<char> = src.chars().collect();
    let mut i = 0;
    let mut tokens = Vec::new();
    let mut lines: Vec<u32> = Vec::new();
    let (mut line, mut counted) = (1u32, 0usize);
    while i < chars.len() {
        lines.resize(tokens.len(), line);
        line += chars[counted..i].iter().filter(|c| **c == '\n').count() as u32;
        counted = i;
        let c = chars[i];
        match c {
            c if c.is_whitespace() => i += 1,
            '/' if i + 1 < chars.len() && chars[i + 1] == '/' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '#' => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
            }
            '(' => { tokens.push(Token::LParen); i += 1; }
            ')' => { tokens.push(Token::RParen); i += 1; }
            '{' => { tokens.push(Token::LBrace); i += 1; }
            '}' => { tokens.push(Token::RBrace); i += 1; }
            '[' => { tokens.push(Token::LBracket); i += 1; }
            ']' => { tokens.push(Token::RBracket); i += 1; }
            ',' => { tokens.push(Token::Comma); i += 1; }
            '.' => { tokens.push(Token::Dot); i += 1; }
            '<' | '>' | '=' | '!' => {
                let two = chars.get(i + 1) == Some(&'=');
                tokens.push(match (c, two) {
                    ('<', false) => Token::Compare("<"),
                    ('<', true) => Token::Compare("<="),
                    ('>', false) => Token::Compare(">"),
                    ('>', true) => Token::Compare(">="),
                    ('=', false) => Token::Equals,
                    ('=', true) => Token::Compare("=="),
                    (_, true) => Token::Compare("!="),
                    _ => return Err(ScriptError(format!("line {line}: unexpected character '!'"))),
                });
                i += 1 + usize::from(two);
            }
            ';' => { tokens.push(Token::Semicolon); i += 1; }
            '+' => { tokens.push(Token::Plus); i += 1; }
            '*' => { tokens.push(Token::Star); i += 1; }
            '%' => { tokens.push(Token::Percent); i += 1; }
            '/' => { tokens.push(Token::Slash); i += 1; }
            '-' => { tokens.push(Token::Minus); i += 1; }
            '"' | '\'' => {
                let quote = c;
                i += 1;
                let mut s = String::new();
                while i < chars.len() && chars[i] != quote {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                        s.push(match chars[i] { 'n' => '\n', 't' => '\t', other => other });
                    } else {
                        s.push(chars[i]);
                    }
                    i += 1;
                }
                if i >= chars.len() {
                    return Err(ScriptError(format!("line {line}: unterminated string")));
                }
                i += 1;
                tokens.push(Token::Str(s));
            }
            c if c.is_ascii_digit() => {
                let start = i;
                while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                    i += 1;
                }
                let text: String = chars[start..i].iter().collect();
                let n: f64 = text.parse().map_err(|_| ScriptError(format!("line {line}: bad number {text}")))?;
                tokens.push(Token::Num(n));
            }
            c if c.is_alphabetic() || c == '_' => {
                let start = i;
                while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                    i += 1;
                }
                tokens.push(Token::Ident(chars[start..i].iter().collect()));
            }
            other => return Err(ScriptError(format!("line {line}: unexpected character '{other}'"))),
        }
    }
    lines.resize(tokens.len(), line);
    Ok((tokens, lines))
}

// ---------------------------------------------------------------- parser

#[derive(Clone, Debug, PartialEq)]
enum Expr {
    Str(String),
    Num(f64),
    Var(String),
    Call { callee: Box<Expr>, args: Vec<Expr> },
    Member { object: Box<Expr>, name: String },
    Binary { op: String, left: Box<Expr>, right: Box<Expr> },
    Neg(Box<Expr>),
    List(Vec<Expr>),
    /// `list[number]`, counted from 0.
    Index(Box<Expr>, Box<Expr>),
    /// `name = value` inside the parentheses of a call.
    Named { name: String, value: Box<Expr> },
}

#[derive(Clone, Debug, PartialEq)]
enum Stmt {
    Let { name: String, value: Expr },
    Assign { name: String, value: Expr },
    Expr(Expr),
    Block(Vec<Stmt>),
    For { name: String, iterable: Expr, body: Vec<Stmt> },
    If { condition: Expr, then: Vec<Stmt>, otherwise: Vec<Stmt> },
    /// A line or block of a timeline: `clip`, `track`, `key`, `shot`, ...
    Word(timeline::Word),
    /// A statement with its source line, for error messages.
    At(u32, Box<Stmt>),
}

struct Parser {
    tokens: Vec<Token>,
    lines: Vec<u32>,
    pos: usize,
    depth: usize,
    /// Timeline blocks around the current token.
    blocks: usize,
}

/// Nesting limit, so that a broken file gives an error, not a stack overflow.
const MAX_DEPTH: usize = 100;
/// A range is a list in memory; a mistake such as `range(0, 1e12)` must be an error, not a frozen editor.
const MAX_RANGE: f32 = 10_000_000.0;

impl Parser {
    fn new(source: &str) -> Result<Parser> {
        let (tokens, lines) = lex(source)?;
        Ok(Parser { tokens, lines, pos: 0, depth: 0, blocks: 0 })
    }
    /// Runs one level of a recursive rule.
    fn nested<T>(&mut self, rule: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.depth >= MAX_DEPTH {
            return Err(ScriptError(format!("nested more than {MAX_DEPTH} levels deep")));
        }
        self.depth += 1;
        let result = rule(self);
        self.depth -= 1;
        result
    }
    /// Line of the token at `pos`; the last line when at the end.
    fn line_at(&self, pos: usize) -> u32 {
        self.lines.get(pos).or(self.lines.last()).copied().unwrap_or(1)
    }
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.pos)
    }
    fn next(&mut self) -> Option<Token> {
        let t = self.tokens.get(self.pos).cloned();
        if t.is_some() {
            self.pos += 1;
        }
        t
    }
    fn expect(&mut self, t: &Token) -> Result<()> {
        if self.peek() == Some(t) {
            self.pos += 1;
            Ok(())
        } else {
            Err(ScriptError(format!("expected {t:?}, found {:?}", self.peek())))
        }
    }

    fn parse_program(&mut self) -> Result<Vec<Stmt>> {
        let mut stmts = Vec::new();
        while self.peek().is_some() {
            if self.peek() == Some(&Token::Semicolon) {
                self.next();
                continue;
            }
            let stmt = self.parse_stmt().map_err(|e| {
                // The offending token is the last one read.
                let line = self.line_at(self.pos.saturating_sub(1));
                ScriptError(format!("line {line}: {}", e.0))
            })?;
            stmts.push(stmt);
        }
        Ok(stmts)
    }

    fn parse_stmt(&mut self) -> Result<Stmt> {
        let line = self.line_at(self.pos);
        Ok(match self.nested(Self::parse_bare_stmt)? {
            block @ Stmt::Block(_) => block,
            other => Stmt::At(line, Box::new(other)),
        })
    }

    /// A word at the start of a timeline line, or of a timeline block.
    fn at_word(&self) -> bool {
        let (Some(Token::Ident(word)), next) = (self.peek(), self.tokens.get(self.pos + 1)) else { return false };
        if self.blocks == 0 {
            return match next {
                Some(Token::Str(_)) => timeline::NAMED.contains(&word.as_str()) || world::NAMED.contains(&word.as_str()),
                Some(Token::LBrace) => word == "movie" || word == "mix" || word == "world",
                // body node {
                Some(Token::Ident(_) | Token::Num(_)) => word == "body" && self.line_at(self.pos) == self.line_at(self.pos + 1),
                _ => false,
            };
        }
        !["let", "var", "for", "if", "else"].contains(&word.as_str())
            && !matches!(next, Some(Token::Equals | Token::LParen | Token::Dot))
    }

    fn parse_word(&mut self) -> Result<Stmt> {
        let line = self.line_at(self.pos);
        let Some(Token::Ident(word)) = self.next() else { unreachable!("checked by at_word") };
        let mut args = Vec::new();
        if word == "track" {
            // track position of [material] item
            match self.next() {
                Some(Token::Ident(property)) => args.push(Expr::Str(property)),
                other => return Err(ScriptError(format!("track: expected a property, found {other:?}"))),
            }
            match self.next() {
                Some(Token::Ident(of)) if of == "of" => {}
                other => return Err(ScriptError(format!("track: expected 'of', found {other:?}"))),
            }
            let material = self.peek() == Some(&Token::Ident("material".into()))
                && self.tokens.get(self.pos + 1) != Some(&Token::LBrace);
            if material {
                self.next();
            }
            args.push(Expr::Str(if material { "material" } else { "node" }.into()));
            args.push(self.parse_expr()?);
        } else if word == "caption" {
            self.parse_caption(line, &mut args)?;
        } else if self.peek().is_some_and(|t| !matches!(t, Token::LBrace | Token::RBrace | Token::Semicolon))
            && self.line_at(self.pos) == line
            // `empty` stands alone; another word may follow on its line.
            && !(word == "empty" && matches!(self.peek(), Some(Token::Ident(_))))
        {
            args.push(self.parse_arg()?);
            while self.peek() == Some(&Token::Comma) {
                self.next();
                args.push(self.parse_arg()?);
            }
        }
        let mut body = None;
        if self.peek() == Some(&Token::LBrace) && (timeline::BLOCKS.contains(&word.as_str()) || world::BLOCKS.contains(&word.as_str()))
        {
            self.blocks += 1;
            let block = self.parse_stmt()?;
            self.blocks -= 1;
            let Stmt::Block(inner) = block else { unreachable!("starts with a brace") };
            body = Some(inner);
        }
        Ok(Stmt::Word(timeline::Word { word, args, body }))
    }

    /// caption text [at [shot /] time] [for seconds]
    fn parse_caption(&mut self, line: u32, args: &mut Vec<Expr>) -> Result<()> {
        args.push(self.parse_expr()?);
        for name in ["at", "for"] {
            let given = self.peek() == Some(&Token::Ident(name.into()))
                && self.line_at(self.pos) == line
                && self.tokens.get(self.pos + 1) != Some(&Token::Equals);
            if !given {
                continue;
            }
            self.next();
            if let (Some(Token::Str(shot)), Some(Token::Slash)) = (self.peek().cloned(), self.tokens.get(self.pos + 1)) {
                self.pos += 2;
                args.push(Expr::Named { name: "shot".into(), value: Box::new(Expr::Str(shot)) });
            }
            args.push(Expr::Named { name: name.into(), value: Box::new(self.parse_expr()?) });
        }
        if self.peek() == Some(&Token::Comma) {
            return Err(ScriptError("caption: write 'caption \"text\" at 1 for 2 { ... }', without commas".into()));
        }
        Ok(())
    }

    fn parse_bare_stmt(&mut self) -> Result<Stmt> {
        if self.at_word() {
            return self.parse_word();
        }
        match self.peek().cloned() {
            Some(Token::LBrace) => {
                self.next();
                let mut inner = Vec::new();
                while self.peek() != Some(&Token::RBrace) {
                    if self.peek().is_none() {
                        return Err(ScriptError("unterminated block".into()));
                    }
                    if self.peek() == Some(&Token::Semicolon) {
                        self.next();
                        continue;
                    }
                    inner.push(self.parse_stmt()?);
                }
                self.next();
                Ok(Stmt::Block(inner))
            }
            Some(Token::Ident(kw)) if kw == "let" || kw == "var" => {
                self.next();
                let name = match self.next() {
                    Some(Token::Ident(n)) => n,
                    other => return Err(ScriptError(format!("expected variable name, found {other:?}"))),
                };
                self.expect(&Token::Equals)?;
                let value = self.parse_expr()?;
                Ok(Stmt::Let { name, value })
            }
            Some(Token::Ident(kw)) if kw == "for" => {
                self.next();
                let name = match self.next() {
                    Some(Token::Ident(n)) => n,
                    other => return Err(ScriptError(format!("expected loop variable, found {other:?}"))),
                };
                match self.next() {
                    Some(Token::Ident(kw)) if kw == "in" => {}
                    other => return Err(ScriptError(format!("expected 'in' in for loop, found {other:?}"))),
                }
                let iterable = self.parse_expr()?;
                Ok(Stmt::For { name, iterable, body: self.parse_body()? })
            }
            Some(Token::Ident(kw)) if kw == "if" && self.tokens.get(self.pos + 1) != Some(&Token::Equals) => {
                self.next();
                let condition = self.parse_expr()?;
                let then = self.parse_body()?;
                let mut otherwise = Vec::new();
                if self.peek() == Some(&Token::Ident("else".into())) {
                    self.next();
                    otherwise = self.parse_body()?;
                }
                Ok(Stmt::If { condition, then, otherwise })
            }
            _ => {
                // Assignment lookahead: Ident '=' (but not a call/member).
                if let (Some(Token::Ident(name)), Some(Token::Equals)) =
                    (self.tokens.get(self.pos).cloned(), self.tokens.get(self.pos + 1).cloned())
                {
                    self.pos += 2;
                    let value = self.parse_expr()?;
                    return Ok(Stmt::Assign { name, value });
                }
                Ok(Stmt::Expr(self.parse_expr()?))
            }
        }
    }

    /// `{ ... }` or a single statement.
    fn parse_body(&mut self) -> Result<Vec<Stmt>> {
        Ok(match self.parse_stmt()? {
            Stmt::Block(inner) => inner,
            single => vec![single],
        })
    }

    /// `or`, then `and`, then comparisons, then arithmetic.
    fn parse_expr(&mut self) -> Result<Expr> {
        self.parse_logic("or", |p| p.parse_logic("and", Self::parse_comparison))
    }

    fn parse_logic(&mut self, op: &str, part: impl Fn(&mut Self) -> Result<Expr>) -> Result<Expr> {
        let mut expr = part(self)?;
        while self.peek() == Some(&Token::Ident(op.into())) && self.tokens.get(self.pos + 1) != Some(&Token::Equals) {
            self.next();
            expr = Expr::Binary { op: op.into(), left: Box::new(expr), right: Box::new(part(self)?) };
        }
        Ok(expr)
    }

    fn parse_comparison(&mut self) -> Result<Expr> {
        let left = self.parse_sum()?;
        let Some(Token::Compare(op)) = self.peek().cloned() else { return Ok(left) };
        self.next();
        Ok(Expr::Binary { op: op.into(), left: Box::new(left), right: Box::new(self.parse_sum()?) })
    }

    fn parse_sum(&mut self) -> Result<Expr> {
        // Additive level: a + b, a - b (Killer arithmetic).
        let mut expr = self.parse_term()?;
        loop {
            let op = match self.peek() {
                Some(Token::Plus) => "+",
                Some(Token::Minus) => "-",
                _ => break,
            };
            self.next();
            let right = self.parse_term()?;
            expr = Expr::Binary { op: op.into(), left: Box::new(expr), right: Box::new(right) };
        }
        Ok(expr)
    }

    fn parse_term(&mut self) -> Result<Expr> {
        let mut expr = self.parse_unary()?;
        loop {
            let op = match self.peek() {
                Some(Token::Star) => "*",
                Some(Token::Slash) => "/",
                Some(Token::Percent) => "%",
                _ => break,
            };
            self.next();
            let right = self.parse_unary()?;
            expr = Expr::Binary { op: op.into(), left: Box::new(expr), right: Box::new(right) };
        }
        Ok(expr)
    }

    fn parse_unary(&mut self) -> Result<Expr> {
        if self.peek() == Some(&Token::Minus) {
            self.next();
            return Ok(Expr::Neg(Box::new(self.nested(Self::parse_unary)?)));
        }
        self.nested(Self::parse_postfix)
    }

    fn parse_postfix(&mut self) -> Result<Expr> {
        let mut expr = self.parse_primary()?;
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.next();
                    let name = match self.next() {
                        Some(Token::Ident(n)) => n,
                        other => return Err(ScriptError(format!("expected member name, found {other:?}"))),
                    };
                    expr = Expr::Member { object: Box::new(expr), name };
                }
                // Only on the same line: the next one may start with a list.
                Some(Token::LBracket) if self.line_at(self.pos) == self.line_at(self.pos - 1) => {
                    self.next();
                    let index = self.parse_expr()?;
                    self.expect(&Token::RBracket)?;
                    expr = Expr::Index(Box::new(expr), Box::new(index));
                }
                Some(Token::LParen) => {
                    self.next();
                    let mut args = Vec::new();
                    if self.peek() != Some(&Token::RParen) {
                        loop {
                            args.push(self.parse_arg()?);
                            if self.peek() == Some(&Token::Comma) {
                                self.next();
                            } else {
                                break;
                            }
                        }
                    }
                    self.expect(&Token::RParen)?;
                    expr = Expr::Call { callee: Box::new(expr), args };
                }
                _ => break,
            }
        }
        Ok(expr)
    }

    fn parse_arg(&mut self) -> Result<Expr> {
        if let (Some(Token::Ident(name)), Some(Token::Equals)) =
            (self.tokens.get(self.pos).cloned(), self.tokens.get(self.pos + 1))
        {
            self.pos += 2;
            return Ok(Expr::Named { name, value: Box::new(self.parse_expr()?) });
        }
        self.parse_expr()
    }

    fn parse_primary(&mut self) -> Result<Expr> {
        match self.next() {
            Some(Token::LBracket) => {
                let mut items = Vec::new();
                while self.peek() != Some(&Token::RBracket) {
                    items.push(self.parse_expr()?);
                    if self.peek() != Some(&Token::Comma) {
                        break;
                    }
                    self.next();
                }
                self.expect(&Token::RBracket)?;
                Ok(Expr::List(items))
            }
            Some(Token::Str(s)) => Ok(Expr::Str(s)),
            Some(Token::Num(n)) => Ok(Expr::Num(n)),
            Some(Token::Ident(name)) => Ok(Expr::Var(name)),
            Some(Token::LParen) => {
                let e = self.parse_expr()?;
                self.expect(&Token::RParen)?;
                Ok(e)
            }
            other => Err(ScriptError(format!("expected expression, found {other:?}"))),
        }
    }
}

// ---------------------------------------------------------------- runtime

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Num(f64),
    /// Studio objects: "studio", "hero:watermelon", ...
    Object(String),
    List(Vec<Value>),
    /// A named argument of a call: `size = 2`.
    Named(String, Box<Value>),
    /// Shape, surface and placed part of a set or character (see `parts`).
    Mesh(std::sync::Arc<Mesh>),
    Material(Box<Material>),
    Part(PartRef),
    None,
}

impl Value {
    fn as_str(&self) -> Result<String> {
        match self {
            Value::Str(s) => Ok(s.clone()),
            other => Err(ScriptError(format!("expected string, got {other:?}"))),
        }
    }
    fn as_f32(&self) -> Result<f32> {
        match self {
            Value::Num(n) => Ok(*n as f32),
            other => Err(ScriptError(format!("expected number, got {other:?}"))),
        }
    }
}

/// The native API surface Killer scripts call. The real Killer VM will
/// register these same functions; see README "Killer improvement list".
pub trait StudioApi {
    fn call(&mut self, object: &str, method: &str, args: &[Value]) -> Result<Value>;
}


fn fmt_num(n: f64) -> String {
    if n.fract() == 0.0 { format!("{}", n as i64) } else { format!("{n}") }
}

/// A colour of `killer/libs/colors.killer`; grey for unknown names.
pub fn color_named(name: &str) -> Color {
    content::color(name).unwrap_or(Color::rgb(0.8, 0.8, 0.8))
}

#[allow(dead_code)]
fn mesh_named(shape: &str, size: f32) -> Mesh { mesh_named_lod(shape, size, 2) }

/// Tessellation budget by part size (performance phase): a part's
/// silhouette error is ~size*(1-cos(pi/seg)); keeping seg proportional
/// to size holds the same screen-space error for every part instead
/// of spending 56x42 subdivided spheres (~18k faces) on a 4cm eye
/// shine. Smooth interpolated normals hide interior facets; only the
/// silhouette needs segments. `lod` scales the whole budget.
fn seg_budget(size: f32, lod: u32) -> u32 {
    let base = if size >= 1.6 { 56 } else if size >= 1.0 { 48 }
        else if size >= 0.65 { 40 } else if size >= 0.42 { 34 }
        else if size >= 0.28 { 28 } else if size >= 0.18 { 22 }
        else if size >= 0.10 { 16 } else { 12 };
    match lod { 0 => (base / 2).max(8), 1 => (base * 3 / 4).max(10),
                2 => base, _ => (base * 8 / 5).max(16) }
}

fn mesh_named_lod(shape: &str, size: f32, lod: u32) -> Mesh {
    let seg = seg_budget(size, lod);
    let rings = (seg * 3 / 4).max(6);
    match shape {
        "box" => Mesh::box_mesh(Vec3::new(size, size, size)),
        // Rounded box = squashed sphere: soft costume/pillow shapes.
        "rounded" => Mesh::rounded_box_lod(Vec3::new(size*1.24, size*1.24, size*1.24), 0.55, seg, rings),
        "stripe" => Mesh::capsule(0.085, 1.72, 14),
        "belt" => Mesh::torus(size, size * 0.13, seg.max(28), 12),
        "capsule" => Mesh::capsule(size * 0.35, size, seg),
        "cone" => Mesh::cone(size * 0.6, size, seg),
        "disc" => Mesh::disc(size, seg.max(24)),
        "torus" => Mesh::torus(size, size * 0.22, seg.max(28), (seg / 2).max(10)),
        "band" => Mesh::torus(size, size * 0.38, seg.max(28), (seg / 2).max(10)),
        // FRUIT WARS weapon/armor shapes.
        "blade" => Mesh::cone(size * 0.16, size, seg.min(20)),
        "spike" => Mesh::cone(size * 0.42, size, seg.min(20)),
        "cylinder" => Mesh::cylinder(size * 0.5, size, seg),
        "orb" => Mesh::sphere(size, seg, rings),
        "ring" => Mesh::torus(size, size * 0.055, (seg * 3 / 2).max(36), 10),
        // Hero body spheres: budget segments, no blanket subdivision
        // (subdivision x4 faces bought no silhouette at these sizes;
        // it stays available via Mesh::subdivided for sculpt work).
        _ => Mesh::sphere(size, seg, rings),
    }
}

struct PlanBuilder {
    plan: MoviePlan,
    stage: stage::Builder,
    lod: u32,
    camera_angle: f32,
    camera_radius: f32,
    camera_target: (f32, f32),
    background: String,
    /// Set made with `Scene()`.
    scene: Option<Scene>,
    own_lights: bool,
    presets: Vec<Emitter>,
    colors: Vec<(String, Color)>,
    surfaces: Vec<(String, Material)>,
    world_presets: world::Presets,
    /// Running a file of [`content`].
    is_content: bool,
}

fn hero_name(object: &str) -> String {
    object.strip_prefix("hero:").unwrap_or(object).to_string()
}

impl StudioApi for PlanBuilder {
    fn call(&mut self, object: &str, method: &str, args: &[Value]) -> Result<Value> {
        match (object, method) {
            ("studio", "title") => {
                self.plan.title = args.first().ok_or_else(|| ScriptError("title(text)".into()))?.as_str()?;
                self.stage.stage.title = Some(self.plan.title.clone());
                Ok(Value::None)
            }
            ("studio", "environment") => {
                self.plan.environment = args.first().ok_or_else(|| ScriptError("environment(name)".into()))?.as_str()?;
                content::check_set(&self.plan.environment)?;
                self.background = self.plan.environment.clone();
                Ok(Value::None)
            }
            ("studio", "background") => {
                // background("purple") — studio gradient for next shots.
                self.background = args.first().ok_or_else(|| ScriptError("background(name)".into()))?.as_str()?;
                content::check_set(&self.background)?;
                Ok(Value::None)
            }
            ("studio", "hero_poster") => {
                // hero_poster("poster_grapes.png", grapes, "thumbs_up", "purple")
                let file = args.first().ok_or_else(|| ScriptError("hero_poster(file, hero, clip, background)".into()))?.as_str()?;
                let hero = match args.get(1) {
                    Some(Value::Object(o)) => hero_name(o),
                    _ => return Err(ScriptError("hero_poster(file, hero, clip, background)".into())),
                };
                let clip = args.get(2).map(|v| v.as_str()).transpose()?.unwrap_or_else(|| "idle".into());
                let background = args.get(3).map(|v| v.as_str()).transpose()?.unwrap_or_else(|| "team".into());
                let option = args.get(4).map(|v| v.as_str()).transpose()?.unwrap_or_default();
                let hidden = if option == "no_sunglasses" {
                    vec!["LensLeft".into(), "LensRight".into(), "Bridge".into(),
                         "TempleLeft".into(), "TempleRight".into(), "LensShineL".into(), "LensShineR".into()]
                } else { Vec::new() };
                self.plan.posters.push(PosterDef {
                    file, hero: Some(hero),
                    clip: clip.to_lowercase().replace([' ', '-'], "_"),
                    background, hidden, width: 1080, height: 1350, also: Vec::new(),
                });
                Ok(Value::None)
            }
            ("studio", "team_poster") => {
                // team_poster("fruit_heroes.png", "team")
                let file = args.first().ok_or_else(|| ScriptError("team_poster(file, background)".into()))?.as_str()?;
                let background = args.get(1).map(|v| v.as_str()).transpose()?.unwrap_or_else(|| "team".into());
                self.plan.posters.push(PosterDef {
                    file, hero: None, clip: "idle".into(), background, hidden: Vec::new(),
                    width: 1080, height: 1350, also: Vec::new(),
                });
                Ok(Value::None)
            }
            ("studio", "faceoff_poster") => {
                // faceoff_poster(file, heroA, clipA, heroB, clipB, background)
                let file = args.first().ok_or_else(|| ScriptError("faceoff_poster(file, heroA, clipA, heroB, clipB, background)".into()))?.as_str()?;
                let hero_of = |i: usize| match args.get(i) {
                    Some(Value::Object(o)) => Ok(hero_name(o)),
                    _ => Err(ScriptError("faceoff_poster(file, heroA, clipA, heroB, clipB, background)".into())),
                };
                let norm = |v: String| v.to_lowercase().replace([' ', '-'], "_");
                let hero = hero_of(1)?;
                let clip = norm(args.get(2).map(|v| v.as_str()).transpose()?.unwrap_or_else(|| "idle".into()));
                let rival = hero_of(3)?;
                let rival_clip = norm(args.get(4).map(|v| v.as_str()).transpose()?.unwrap_or_else(|| "idle".into()));
                let background = args.get(5).map(|v| v.as_str()).transpose()?.unwrap_or_else(|| "dark_castle".into());
                self.plan.posters.push(PosterDef {
                    file, hero: Some(hero), clip, background, hidden: Vec::new(),
                    width: 1080, height: 1350, also: vec![(rival, rival_clip)],
                });
                Ok(Value::None)
            }
            ("studio", "lod") => {
                // lod(0|1|2) — tessellation level for following parts.
                self.lod = args.first().map(|v| v.as_f32()).transpose()?.unwrap_or(2.0) as u32;
                Ok(Value::None)
            }
            ("studio", "watermelon_hero") => {
                self.plan.hero = "watermelon".into();
                Ok(Value::Object("hero:watermelon".into()))
            }
            ("studio", "camera") => {
                // camera("cinematic", radius) or camera(angle_degrees, radius)
                if let Some(a) = args.first() {
                    if let Value::Num(deg) = a {
                        self.camera_angle = (*deg as f32).to_radians();
                    }
                }
                if let Some(r) = args.get(1) {
                    self.camera_radius = r.as_f32()?;
                }
                Ok(Value::None)
            }
            ("studio", "orbit") => {
                // orbit(degrees) — camera sweep for the next segment.
                let deg = args.first().ok_or_else(|| ScriptError("orbit(degrees)".into()))?.as_f32()?;
                self.camera_angle += deg.to_radians();
                Ok(Value::None)
            }
            ("studio", "focus") => {
                // focus(hero) — cinematic camera looks at that hero.
                let hero = match args.first() {
                    Some(Value::Object(o)) => hero_name(o),
                    _ => return Err(ScriptError("focus(hero)".into())),
                };
                let pos = self.plan.character(&hero).map(|c| c.node.transform.position)
                    .ok_or_else(|| ScriptError(format!("unknown character '{hero}'")))?;
                self.camera_target = (pos.x, pos.y + 1.6);
                Ok(Value::None)
            }
            ("studio", "focus_at") => {
                self.camera_target = (args[0].as_f32()?, args[1].as_f32()?);
                Ok(Value::None)
            }
            ("studio", "poster") => {
                // poster("fruit_heroes.png", at_seconds)
                let file = args.first().ok_or_else(|| ScriptError("poster(file, seconds)".into()))?.as_str()?;
                let at = args.get(1).map(|v| v.as_f32()).transpose()?.unwrap_or(0.0);
                self.plan.poster = Some((file, at));
                Ok(Value::None)
            }
            ("studio", "play") => {
                // play(hero, "flying_kick", seconds [, "caption"])
                let hero = match args.first() {
                    Some(Value::Object(o)) => hero_name(o),
                    _ => self.plan.hero.clone(),
                };
                let clip = args.get(1).ok_or_else(|| ScriptError("play(hero, clip, seconds)".into()))?.as_str()?;
                if self.plan.clip_for(&hero, &clip).is_none() {
                    return Err(ScriptError(format!(
                        "unknown animation clip '{clip}' for {hero}"
                    )));
                }
                let seconds = args.get(2).map(|v| v.as_f32()).transpose()?.unwrap_or(1.0);
                let caption = args.get(3).map(|v| v.as_str()).transpose()?;
                let from = self.plan.segments.last().map(|s: &Segment| s.camera_to).unwrap_or(0.0);
                self.plan.segments.push(Segment {
                    hero,
                    clip: clip.to_lowercase().replace([' ', '-'], "_"),
                    also: Vec::new(),
                    camera_target: self.camera_target,
                    seconds,
                    camera_from: from,
                    camera_to: self.camera_angle,
                    camera_radius: self.camera_radius,
                    caption,
                    background: self.background.clone(),
                });
                Ok(Value::None)
            }
            ("studio", "also") => {
                // also(hero, "flex") — simultaneous team performance in
                // the current shot.
                let hero = match args.first() {
                    Some(Value::Object(o)) => hero_name(o),
                    _ => return Err(ScriptError("also(hero, clip)".into())),
                };
                let clip = args.get(1).ok_or_else(|| ScriptError("also(hero, clip)".into()))?.as_str()?;
                if self.plan.clip_for(&hero, &clip).is_none() {
                    return Err(ScriptError(format!("unknown animation clip '{clip}' for {hero}")));
                }
                let seg = self.plan.segments.last_mut()
                    .ok_or_else(|| ScriptError("studio.also(...) needs a studio.play(...) shot first".into()))?;
                seg.also.push((hero, clip.to_lowercase().replace([' ', '-'], "_")));
                Ok(Value::None)
            }
            ("studio", "render_movie") => {
                if let Some(dir) = args.first() {
                    self.plan.output_dir = dir.as_str()?;
                }
                if let Some(frames) = args.get(1) {
                    self.plan.frames = frames.as_f32()? as u32;
                }
                Ok(Value::None)
            }
            ("studio", "character") => {
                // character("GrapesHero") — begin a character defined
                // entirely in Killer code; many heroes can share a scene.
                let name = args.first().ok_or_else(|| ScriptError("character(name)".into()))?.as_str()?;
                if self.plan.characters.is_empty() {
                    self.plan.hero = name.clone();
                }
                if let Some(existing) = self.plan.character_mut(&name) {
                    existing.node = Node::new(&name);
                    existing.clips.clear();
                    existing.rig = Rig::default();
                    existing.facial = FacialController::default();
                    existing.state_machine = StateMachine::default();
                    existing.expression = "neutral".into();
                    existing.config = CharacterConfig { name: name.clone(), ..Default::default() };
                } else {
                    self.plan.characters.push(CharacterDef {
                        name: name.clone(),
                        node: Node::new(&name),
                        clips: HashMap::new(),
                        rig: Rig::default(),
                        expression: "neutral".into(),
                        facial: FacialController::default(),
                        state_machine: StateMachine::default(),
                        config: CharacterConfig { name: name.clone(), ..Default::default() },
                    });
                }
                Ok(Value::Object(format!("hero:{name}")))
            }
            (obj, "place") if obj.starts_with("hero:") => {
                // hero.place(x, z) or hero.place(x, y, z) — stage position.
                let name = hero_name(obj);
                let (x, y, z) = if args.len() >= 3 {
                    (args[0].as_f32()?, args[1].as_f32()?, args[2].as_f32()?)
                } else {
                    (args[0].as_f32()?, 0.0, args[1].as_f32()?)
                };
                let c = self.plan.character_mut(&name)
                    .ok_or_else(|| ScriptError(format!("unknown character '{name}'")))?;
                c.node.transform.position = Vec3::new(x, y, z);
                Ok(Value::None)
            }
            (obj, "scale") if obj.starts_with("hero:") => {
                let name = hero_name(obj);
                let s = args.first().ok_or_else(|| ScriptError("scale(s)".into()))?.as_f32()?;
                let c = self.plan.character_mut(&name)
                    .ok_or_else(|| ScriptError(format!("unknown character '{name}'")))?;
                c.node.transform.scale = Vec3::new(s, s, s);
                Ok(Value::None)
            }
            (obj, "part") if obj.starts_with("hero:") => {
                // hero.part(parent, name, shape, size, color, x, y, z)
                let get_s = |i: usize| args.get(i).ok_or_else(|| ScriptError("part(parent,name,shape,size,color,x,y,z)".into()))?.as_str();
                let get_n = |i: usize| args.get(i).ok_or_else(|| ScriptError("part(parent,name,shape,size,color,x,y,z)".into()))?.as_f32();
                let (parent, name, shape) = (get_s(0)?, get_s(1)?, get_s(2)?);
                let (size, color) = (get_n(3)?, get_s(4)?);
                let pos = Vec3::new(get_n(5)?, get_n(6)?, get_n(7)?);
                let material = if color == "gold" {
                    Material::glowing(color_named(&color), Color::rgb(0.18, 0.10, 0.0))
                } else {
                    Material::shiny(color_named(&color))
                };
                let node = Node::new(&name).with_mesh(mesh_named_lod(&shape, size, self.lod), material).at(pos);
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError("call studio.character(name) before hero.part(...)".into()))?.node;
                if parent == hero.name {
                    hero.children.push(node);
                } else {
                    let p = hero.find_mut(&parent).ok_or_else(|| ScriptError(format!("unknown parent part '{parent}'")))?;
                    p.children.push(node);
                }
                Ok(Value::None)
            }
            (obj, "part_scale") if obj.starts_with("hero:") => {
                let name = args.first().ok_or_else(|| ScriptError("part_scale(name,sx,sy,sz)".into()))?.as_str()?;
                let scale = Vec3::new(args[1].as_f32()?, args[2].as_f32()?, args[3].as_f32()?);
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError("no character defined".into()))?.node;
                let node = hero.find_mut(&name).ok_or_else(|| ScriptError(format!("unknown part '{name}'")))?;
                node.transform.scale = scale;
                Ok(Value::None)
            }
            (obj, "part_rot") if obj.starts_with("hero:") => {
                let name = args.first().ok_or_else(|| ScriptError("part_rot(name,rx,ry,rz)".into()))?.as_str()?;
                let rot = Quat::from_euler(args[1].as_f32()?, args[2].as_f32()?, args[3].as_f32()?);
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError("no character defined".into()))?.node;
                let node = hero.find_mut(&name).ok_or_else(|| ScriptError(format!("unknown part '{name}'")))?;
                node.transform.rotation = rot;
                Ok(Value::None)
            }
            (obj, "part_finish") if obj.starts_with("hero:") => {
                // part_finish(name, "glossy"|"matte"|"glow") — costume shine.
                let name = args.first().ok_or_else(|| ScriptError("part_finish(name, finish)".into()))?.as_str()?;
                let finish = args.get(1).ok_or_else(|| ScriptError("part_finish(name, finish)".into()))?.as_str()?;
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError("no character defined".into()))?.node;
                let node = hero.find_mut(&name).ok_or_else(|| ScriptError(format!("unknown part '{name}'")))?;
                if let Some(m) = &mut node.material {
                    match finish.as_str() {
                        "glossy" => { m.shininess = 1.0; m.clearcoat = 1.0; }
                        "matte" => { m.shininess = 0.12; m.clearcoat = 0.05; }
                        "glow" => { m.shininess = 0.6; m.emissive = m.color.scaled(0.35); }
                        "energy" => { m.shininess = 0.9; m.clearcoat = 1.0; m.emissive = m.color.scaled(0.85); }
                        "metal" => { m.shininess = 1.0; m.clearcoat = 1.0; m.subsurface = 0.0; }
                        other => return Err(ScriptError(format!("unknown finish '{other}'"))),
                    }
                }
                Ok(Value::None)
            }
            (obj, "clip") if obj.starts_with("hero:") => {
                // hero.clip("jump", 1.0) — animation defined in Killer,
                // owned by this character.
                let name = args.first().ok_or_else(|| ScriptError("clip(name,seconds)".into()))?.as_str()?;
                let duration = args.get(1).map(|v| v.as_f32()).transpose()?.unwrap_or(1.0);
                let key = name.to_lowercase().replace([' ', '-'], "_");
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError(format!("unknown character '{cname}'")))?;
                c.clips.insert(key.clone(), Clip { name: key, duration, tracks: Vec::new() });
                Ok(Value::None)
            }
            (obj, "key") if obj.starts_with("hero:") => {
                // hero.key(clip, node, time, x,y,z, rx,ry,rz)
                let clip_name = args.first().ok_or_else(|| ScriptError("key(clip,node,time,x,y,z,rx,ry,rz)".into()))?.as_str()?;
                let node_name = args[1].as_str()?;
                let n = |i: usize| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(0.0));
                let key = Key::new(n(2)?, Vec3::new(n(3)?, n(4)?, n(5)?), Vec3::new(n(6)?, n(7)?, n(8)?));
                let clip_key = clip_name.to_lowercase().replace([' ', '-'], "_");
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError(format!("unknown character '{cname}'")))?;
                let clip = c.clips.get_mut(&clip_key)
                    .ok_or_else(|| ScriptError(format!("define hero.clip(\"{clip_name}\", seconds) before hero.key(...)")))?;
                if let Some(track) = clip.tracks.iter_mut().find(|t| t.node == node_name) {
                    track.keys.push(key);
                    track.keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
                } else {
                    clip.tracks.push(Track { node: node_name, keys: vec![key] });
                }
                Ok(Value::None)
            }
            (obj, "key_scale") if obj.starts_with("hero:") => {
                // hero.key_scale(clip, node, time, sx, sy, sz) — energy
                // effects grow/shrink: auras, portals, shockwaves.
                let clip_name = args.first().ok_or_else(|| ScriptError("key_scale(clip,node,time,sx,sy,sz)".into()))?.as_str()?;
                let node_name = args[1].as_str()?;
                let n = |i: usize| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(1.0));
                let key = Key::scale_key(n(2)?, n(3)?, n(4)?, n(5)?);
                let clip_key = clip_name.to_lowercase().replace([' ', '-'], "_");
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError(format!("unknown character '{cname}'")))?;
                let clip = c.clips.get_mut(&clip_key)
                    .ok_or_else(|| ScriptError(format!("define hero.clip(\"{clip_name}\", seconds) before hero.key_scale(...)")))?;
                // Scale keys merge into the node's track: keep any
                // position/rotation key at the same time.
                if let Some(track) = clip.tracks.iter_mut().find(|t| t.node == node_name) {
                    if let Some(existing) = track.keys.iter_mut().find(|k| (k.time - key.time).abs() < 1e-4) {
                        existing.scale = key.scale;
                    } else {
                        track.keys.push(key);
                        track.keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
                    }
                } else {
                    clip.tracks.push(Track { node: node_name, keys: vec![key] });
                }
                Ok(Value::None)
            }
            (obj, "material") if obj.starts_with("hero:") => {
                // hero.material(part, "grape_skin") — PBR preset.
                let name = args.first().ok_or_else(|| ScriptError("material(part, preset)".into()))?.as_str()?;
                let preset = args.get(1).ok_or_else(|| ScriptError("material(part, preset)".into()))?.as_str()?;
                let seed = args.get(2).map(|v| v.as_f32()).transpose()?.unwrap_or(0.0);
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?.node;
                // Apply to exact part, or every part whose name starts
                // with the given prefix (e.g. "Grape" -> whole cluster).
                fn apply(node: &mut Node, name: &str, preset: &str, seed: f32, count: &mut usize) {
                    if node.name == name || node.name.starts_with(name) {
                        if let Some(m) = &mut node.material {
                            let color = m.color;
                            *m = content::surface(preset, color).unwrap_or(Material::shiny(color));
                            m.seed = seed + *count as f32 * 1.37;
                            *count += 1;
                        }
                    }
                    for c in &mut node.children { apply(c, name, preset, seed, count); }
                }
                let mut count = 0usize;
                apply(hero, &name, &preset, seed, &mut count);
                if count == 0 { return Err(ScriptError(format!("unknown part '{name}'"))); }
                Ok(Value::None)
            }
            (obj, "pbr") if obj.starts_with("hero:") => {
                // hero.pbr(part, roughness, metallic, specular, subsurface, clearcoat)
                let name = args.first().ok_or_else(|| ScriptError("pbr(part,rough,metal,spec,sss,coat)".into()))?.as_str()?;
                let n = |i: usize| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(0.0));
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?.node;
                let node = hero.find_mut(&name).ok_or_else(|| ScriptError(format!("unknown part '{name}'")))?;
                if let Some(m) = &mut node.material {
                    *m = Material::pbr(m.color, n(1)?, n(2)?, n(3)?, n(4)?, n(5)?);
                }
                Ok(Value::None)
            }
            (obj, "bone") if obj.starts_with("hero:") => {
                // hero.bone(name, parent, x, y, z) — skeletal rig bone
                // (a scene node; parts parented to it follow FK posing).
                let name = args.first().ok_or_else(|| ScriptError("bone(name,parent,x,y,z)".into()))?.as_str()?;
                let parent = args.get(1).ok_or_else(|| ScriptError("bone(name,parent,x,y,z)".into()))?.as_str()?;
                let pos = Vec3::new(args[2].as_f32()?, args[3].as_f32()?, args[4].as_f32()?);
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                let parent_opt = if parent == cname { None } else { Some(parent.as_str()) };
                c.rig.add_bone(&name, parent_opt, pos).map_err(ScriptError)?;
                let node = Node::new(&name).at(pos);
                if parent == cname {
                    c.node.children.push(node);
                } else {
                    let p = c.node.find_mut(&parent).ok_or_else(|| ScriptError(format!("unknown bone parent '{parent}'")))?;
                    p.children.push(node);
                }
                Ok(Value::None)
            }
            (obj, "bind") if obj.starts_with("hero:") => {
                // hero.bind(part, bone, weight) — skinning weight record.
                let part = args.first().ok_or_else(|| ScriptError("bind(part,bone,weight)".into()))?.as_str()?;
                let bone = args.get(1).ok_or_else(|| ScriptError("bind(part,bone,weight)".into()))?.as_str()?;
                let weight = args.get(2).map(|v| v.as_f32()).transpose()?.unwrap_or(1.0);
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                c.rig.bind(&part, &bone, weight).map_err(ScriptError)?;
                Ok(Value::None)
            }
            (obj, "expression") if obj.starts_with("hero:") => {
                // hero.expression("happy"|"determined"|"surprised"|"laugh"|
                // "sad"|"angry"|"shocked"|"smirk") — blendshape preset.
                let name = args.first().ok_or_else(|| ScriptError("expression(name)".into()))?.as_str()?;
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                c.facial.set_expression(&name).map_err(ScriptError)?;
                c.expression = name;
                Ok(Value::None)
            }
            (obj, "blendshape") if obj.starts_with("hero:") => {
                // hero.blendshape("smile", 0.8) — one facial channel:
                // blink/smile/frown/brow_raise/brow_angry/jaw_open/cheek_raise.
                let channel = args.first().ok_or_else(|| ScriptError("blendshape(channel, weight)".into()))?.as_str()?;
                let weight = args.get(1).map(|v| v.as_f32()).transpose()?.unwrap_or(1.0);
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                c.facial.set(&channel, weight).map_err(ScriptError)?;
                Ok(Value::None)
            }
            (obj, "gaze") if obj.starts_with("hero:") => {
                // hero.gaze(x, y) — eyes look left/right/up/down (-1..1).
                let x = args.first().map(|v| v.as_f32()).transpose()?.unwrap_or(0.0);
                let y = args.get(1).map(|v| v.as_f32()).transpose()?.unwrap_or(0.0);
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                c.facial.set_gaze(x, y);
                Ok(Value::None)
            }
            (obj, "ik") if obj.starts_with("hero:") => {
                // hero.ik(clip, upper, lower, time, l1, l2, reach, direction_deg)
                // Two-bone IK key: limb reaches `reach` units at
                // direction_deg from straight-down toward forward.
                let clip_name = args.first().ok_or_else(|| ScriptError("ik(clip,upper,lower,time,l1,l2,reach,dir_deg)".into()))?.as_str()?;
                let upper = args[1].as_str()?; let lower = args[2].as_str()?;
                let n = |i: usize| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(0.0));
                let (time, l1, l2, reach) = (n(3)?, n(4)?, n(5)?, n(6)?);
                let direction = n(7)?.to_radians();
                let (upper_rx, lower_rx) = ik_pose(l1, l2, reach, direction);
                let clip_key = clip_name.to_lowercase().replace([' ', '-'], "_");
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname)
                    .ok_or_else(|| ScriptError(format!("unknown character '{cname}'")))?;
                let clip = c.clips.get_mut(&clip_key)
                    .ok_or_else(|| ScriptError(format!("define hero.clip(\"{clip_name}\", seconds) before hero.ik(...)")))?;
                for (node, rx) in [(upper, upper_rx), (lower, lower_rx)] {
                    let key = Key::rot(time, rx, 0.0, 0.0);
                    if let Some(track) = clip.tracks.iter_mut().find(|t| t.node == node) {
                        if let Some(existing) = track.keys.iter_mut().find(|k| (k.time - time).abs() < 1e-4) {
                            existing.rotation = key.rotation;
                        } else {
                            track.keys.push(key);
                            track.keys.sort_by(|a, b| a.time.partial_cmp(&b.time).unwrap());
                        }
                    } else {
                        clip.tracks.push(Track { node, keys: vec![key] });
                    }
                }
                Ok(Value::None)
            }
            (obj, "state") if obj.starts_with("hero:") => {
                // hero.state("walk") — state-machine transition,
                // validated (idle/walk/run/jump/fall/land/attack/defend).
                let name = args.first().ok_or_else(|| ScriptError("state(name)".into()))?.as_str()?;
                let to = AnimState::from_name(&name)
                    .ok_or_else(|| ScriptError(format!("unknown animation state '{name}'")))?;
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                if !c.state_machine.transition(to) {
                    return Err(ScriptError(format!(
                        "invalid animation transition {} -> {}", c.state_machine.current.name(), to.name())));
                }
                Ok(Value::None)
            }
            (obj, "visible") if obj.starts_with("hero:") => {
                let name = args.first().ok_or_else(|| ScriptError("visible(part, 0|1)".into()))?.as_str()?;
                let on = args.get(1).map(|v| v.as_f32()).transpose()?.unwrap_or(1.0) > 0.5;
                let cname = hero_name(obj);
                let hero = &mut self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?.node;
                let node = hero.find_mut(&name).ok_or_else(|| ScriptError(format!("unknown part '{name}'")))?;
                node.visible = on;
                Ok(Value::None)
            }

            ("studio", "physics") => {
                // studio.physics(gravity) — physics world gravity.
                self.plan.gravity = args.first().map(|v| v.as_f32()).transpose()?.unwrap_or(9.8);
                if !(0.0..=30.0).contains(&self.plan.gravity) {
                    return Err(ScriptError("physics gravity must be 0..30".into()));
                }
                Ok(Value::None)
            }
            ("studio", "debris") => {
                // studio.debris(x, y, z, count, seed, power, start [, color])
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                let count = n(3, 24.0)? as usize;
                if count == 0 || count > 400 {
                    return Err(ScriptError("debris count must be 1..400".into()));
                }
                self.plan.debris.push(DebrisDef {
                    origin: Vec3::new(n(0,0.0)?, n(1,0.3)?, n(2,0.0)?),
                    count, seed: n(4,42.0)? as u64, power: n(5,3.0)?,
                    start: n(6,0.0)?,
                    color: args.get(7).map(|v| v.as_str()).transpose()?
                        .unwrap_or_else(|| "stone".into()),
                });
                Ok(Value::None)
            }
            (obj, "cloth") if obj.starts_with("hero:") => {
                // hero.cloth(wind_x, wind_z [, color]) — simulated cape.
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                self.plan.cloths.push(ClothDef {
                    hero: hero_name(obj),
                    wind: Vec3::new(n(0,0.6)?, 0.0, n(1,-2.2)?),
                    color: args.get(2).map(|v| v.as_str()).transpose()?
                        .unwrap_or_else(|| "cape_red".into()),
                });
                Ok(Value::None)
            }
            ("studio", "lens") => {
                // studio.lens(50) — 24/35/50/85mm presets (any 8..300).
                let mm = args.first().ok_or_else(|| ScriptError("lens(mm)".into()))?.as_f32()?;
                if !(8.0..=300.0).contains(&mm) {
                    return Err(ScriptError("lens must be 8..300mm".into()));
                }
                self.plan.lens_mm = mm;
                Ok(Value::None)
            }
            ("studio", "aperture") => {
                // studio.aperture(0.6) — DOF strength 0..1.
                let a = args.first().ok_or_else(|| ScriptError("aperture(0..1)".into()))?.as_f32()?;
                self.plan.aperture = a.clamp(0.0, 1.0);
                Ok(Value::None)
            }
            ("studio", "camera_key") => {
                // studio.camera_key(time, x,y,z, tx,ty,tz, lens_mm)
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                let key = CameraKey {
                    time: n(0,0.0)?,
                    position: Vec3::new(n(1,0.0)?, n(2,2.2)?, n(3,9.0)?),
                    target: Vec3::new(n(4,0.0)?, n(5,1.9)?, n(6,0.0)?),
                    lens_mm: n(7,35.0)?,
                };
                match &mut self.plan.camera_path {
                    Some(path) => {
                        path.keys.push(key);
                        path.keys.sort_by(|a,b| a.time.partial_cmp(&b.time).unwrap());
                    }
                    None => self.plan.camera_path = Some(CameraPath::new(vec![key])),
                }
                Ok(Value::None)
            }
            ("studio", "shake") => {
                // studio.shake(time, amplitude [, seed]) — impact shake.
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                self.plan.shakes.push(ShakeDef {
                    time: n(0,0.0)?, amplitude: n(1,0.15)?, seed: n(2,7.0)? as u64,
                });
                Ok(Value::None)
            }
            ("studio", "composite") => {
                // studio.composite(bloom, glare, fog, grain, temperature, saturation)
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                let c = &mut self.plan.composite;
                c.bloom = n(0, c.bloom)?; c.glare = n(1, c.glare)?;
                c.fog = n(2, c.fog)?; c.grain = n(3, c.grain)?;
                c.temperature = n(4, c.temperature)?; c.saturation = n(5, c.saturation)?;
                Ok(Value::None)
            }
            ("studio", "vfx") => {
                // studio.vfx("void_portal", x, y, z, seed, start, duration)
                let preset = args.first().ok_or_else(|| ScriptError("vfx(preset,x,y,z,seed,start,duration)".into()))?.as_str()?;
                content::emitter(&preset)?;
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                self.plan.vfx.push(VfxDef { preset, hero: None,
                    origin: Vec3::new(n(1,0.0)?, n(2,1.5)?, n(3,0.0)?),
                    seed: n(4,42.0)? as u64, start: n(5,0.0)?, duration: n(6,1.6)? });
                Ok(Value::None)
            }
            (obj, "config") if obj.starts_with("hero:") => {
                // hero.config("body", "apple") — shared-framework config.
                // Keys: body/skin/skin_dark/skin_light/skin_preset/armor/
                // armor_preset/trim/cape/iris/energy/energy_core/crown/
                // weapon/scale_color/brow_tilt/body_width
                let key = args.first().ok_or_else(|| ScriptError("config(key, value)".into()))?.as_str()?;
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                let cfg = &mut c.config;
                match key.as_str() {
                    "body" => cfg.body = args[1].as_str()?,
                    "skin_preset" => cfg.skin_preset = args[1].as_str()?,
                    "armor_preset" => cfg.armor_preset = args[1].as_str()?,
                    "crown" => cfg.crown = args[1].as_str()?,
                    "weapon" => cfg.weapon = args[1].as_str()?,
                    "skin" => cfg.skin = color_named(&args[1].as_str()?),
                    "skin_dark" => cfg.skin_dark = color_named(&args[1].as_str()?),
                    "skin_light" => cfg.skin_light = color_named(&args[1].as_str()?),
                    "armor" => cfg.armor = color_named(&args[1].as_str()?),
                    "trim" => cfg.trim = color_named(&args[1].as_str()?),
                    "cape" => cfg.cape = color_named(&args[1].as_str()?),
                    "iris" => cfg.iris = color_named(&args[1].as_str()?),
                    "energy" => cfg.energy = color_named(&args[1].as_str()?),
                    "energy_core" => cfg.energy_core = color_named(&args[1].as_str()?),
                    "scale_color" => cfg.scale_color = color_named(&args[1].as_str()?),
                    "brow_tilt" => cfg.brow_tilt = args[1].as_f32()?,
                    "body_width" => cfg.body_width = args[1].as_f32()?,
                    other => return Err(ScriptError(format!("unknown config key '{other}'"))),
                }
                cfg.validate().map_err(ScriptError)?;
                if ["body", "crown", "weapon"].contains(&key.as_str()) {
                    parts::check_choice(&key, &args[1].as_str()?)?;
                }
                Ok(Value::None)
            }
            (obj, "build") if obj.starts_with("hero:") => {
                // hero.build() — generate body/face/crown/armor/limbs/
                // weapon + rig + standard clips from config (shared
                // framework; character differences live in config only).
                let cname = hero_name(obj);
                let pos = self.plan.character(&cname)
                    .map(|c| c.node.transform.position).unwrap_or(Vec3::ZERO);
                let cfg = self.plan.character(&cname)
                    .ok_or_else(|| ScriptError("no character".into()))?.config.clone();
                let (mut node, rig) = content::character(&cfg)?;
                node.transform.position = pos;
                let c = self.plan.character_mut(&cname).unwrap();
                c.node = node;
                c.rig = rig;
                for (name, clip) in content::standard_clips()? { c.clips.insert(name.clone(), clip.clone()); }
                Ok(Value::None)
            }
            (obj, "framework_walk") if obj.starts_with("hero:") => {
                // hero.framework_walk() — replace walk/run with shared
                // IK foot-plant clips (Grape migration, no identity change).
                let cname = hero_name(obj);
                let c = self.plan.character_mut(&cname).ok_or_else(|| ScriptError("no character".into()))?;
                let std_clips = content::standard_clips()?;
                for name in ["walk", "run", "attack", "defend"] {
                    if let Some(clip) = std_clips.get(name) {
                        c.clips.insert(name.into(), clip.clone());
                    }
                }
                Ok(Value::None)
            }
            (obj, "vfx") if obj.starts_with("hero:") => {
                // hero.vfx("solar_sword", seed, start, duration [, x,y,z])
                let preset = args.first().ok_or_else(|| ScriptError("vfx(preset,seed,start,duration)".into()))?.as_str()?;
                content::emitter(&preset)?;
                let n = |i: usize, d: f32| args.get(i).map(|v| v.as_f32()).transpose().map(|o| o.unwrap_or(d));
                self.plan.vfx.push(VfxDef { preset, hero: Some(hero_name(obj)),
                    origin: Vec3::new(n(4,0.9)?, n(5,2.2)?, n(6,0.45)?),
                    seed: n(1,42.0)? as u64, start: n(2,0.0)?, duration: n(3,1.6)? });
                Ok(Value::None)
            }
            (obj, "cape") if obj.starts_with("hero:") => Ok(Value::None),
            ("studio", m) if stage::METHODS.contains(&m) => self.stage.call(m, args),
            ("studio", m) if parts::STUDIO.contains(&m) => parts::studio_call(self, m, args),
            ("studio", m) if world::STUDIO.contains(&m) => world::studio_call(self, m, args),
            ("scene", m) => parts::scene_call(self, m, args),
            (obj, m) if obj.starts_with("hero:") && parts::HERO.contains(&m) => parts::hero_call(self, obj, m, args),
            (obj, m) => {
                let hint = if obj == "studio" {
                    suggest(m, STUDIO_METHODS.iter().chain(stage::METHODS).chain(&parts::STUDIO).copied())
                } else {
                    suggest(m, HERO_METHODS.iter().chain(&parts::HERO).copied())
                };
                Err(ScriptError(format!("unknown Studio call {obj}.{m}(){hint}")))
            }
        }
    }
}

/// Method names, for "did you mean" hints.
const STUDIO_METHODS: &[&str] = &[
    "title", "environment", "background", "hero_poster", "team_poster", "faceoff_poster", "lod",
    "watermelon_hero", "camera", "orbit", "focus", "focus_at", "poster", "play", "also",
    "render_movie", "character", "physics", "debris", "lens", "aperture", "camera_key", "shake",
    "composite", "vfx",
];
const HERO_METHODS: &[&str] = &[
    "place", "scale", "part", "part_scale", "part_rot", "part_finish", "clip", "key", "key_scale",
    "material", "pbr", "bone", "bind", "expression", "blendshape", "gaze", "ik", "state", "visible",
    "cloth", "config", "build", "framework_walk", "vfx", "cape",
];

/// `, did you mean 'x'?` when a known name is close enough, else nothing.
fn suggest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> String {
    let distance = |a: &str, b: &str| {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.chars().enumerate() {
            let mut diagonal = row[0];
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let next = (diagonal + usize::from(ca != *cb)).min(row[j] + 1).min(row[j + 1] + 1);
                diagonal = std::mem::replace(&mut row[j + 1], next);
            }
        }
        row[b.len()]
    };
    known
        .map(|k| (distance(name, k), k))
        .filter(|(d, k)| *d <= 2 && *d < k.chars().count())
        .min()
        .map(|(_, k)| format!(", did you mean '{k}'?"))
        .unwrap_or_default()
}

struct Interpreter {
    vars: HashMap<String, Value>,
    api: PlanBuilder,
    base_dir: std::path::PathBuf,
    /// False for text that must not read other files (saved projects).
    may_include: bool,
    /// Name of the included file being run; empty for the main script.
    file: String,
    /// The error on its way up already names its line.
    located: bool,
    /// Embedding program (editor commands, computed values); `None` for movie scripts.
    host: Option<Box<dyn Host>>,
}

impl Interpreter {
    fn run(&mut self, stmts: &[Stmt]) -> Result<()> {
        for stmt in stmts {
            self.stmt(stmt)?;
        }
        Ok(())
    }
    fn stmt(&mut self, stmt: &Stmt) -> Result<()> {
        match stmt {
            Stmt::Let { name, value } | Stmt::Assign { name, value } => {
                let v = self.expr(value)?;
                self.vars.insert(name.clone(), v);
                Ok(())
            }
            Stmt::Expr(e) => {
                self.expr(e)?;
                Ok(())
            }
            Stmt::Block(inner) => self.run(inner),
            Stmt::Word(w) => timeline::run(self, w),
            Stmt::If { condition, then, otherwise } => {
                let yes = self.truth(condition)?;
                self.run(if yes { then } else { otherwise })
            }
            Stmt::At(line, inner) => self.stmt(inner).map_err(|e| {
                if std::mem::replace(&mut self.located, true) {
                    return e;
                }
                let file = if self.file.is_empty() { String::new() } else { format!("{}, ", self.file) };
                ScriptError(format!("{file}line {line}: {}", e.0))
            }),
            Stmt::For { name, iterable, body } => {
                // for i in range(0, 12) { ... } — Killer loops build
                // grape clusters, strawberry seeds, stripes, teams.
                let items = match self.expr(iterable)? {
                    Value::List(items) => items,
                    other => return Err(ScriptError(format!("for loop needs a list/range, got {other:?}"))),
                };
                for item in items {
                    self.tick()?;
                    self.vars.insert(name.clone(), item);
                    self.run(body)?;
                }
                Ok(())
            }
        }
    }
    fn tick(&mut self) -> Result<()> {
        match self.host.as_mut() {
            Some(h) => h.tick(),
            None => Ok(()),
        }
    }
    /// Content files calculate with 32-bit numbers.
    fn num(&self, n: f64) -> Value {
        Value::Num(if self.api.is_content { f64::from(n as f32) } else { n })
    }
    fn truth(&mut self, e: &Expr) -> Result<bool> {
        match self.expr(e)? {
            Value::Num(n) => Ok(n != 0.0),
            other => Err(ScriptError(format!("expected true or false, got {other:?}"))),
        }
    }
    fn expr(&mut self, expr: &Expr) -> Result<Value> {
        match expr {
            Expr::Str(s) => Ok(Value::Str(s.clone())),
            Expr::Num(n) => Ok(self.num(*n)),
            Expr::Var(name) => {
                if name == "studio" {
                    return Ok(Value::Object("studio".into()));
                }
                // true/false are 1/0. A script's own variable of that name wins.
                let constant = match name.as_str() {
                    "true" => Some(Value::Num(1.0)),
                    "false" => Some(Value::Num(0.0)),
                    _ => None,
                };
                self.vars
                    .get(name)
                    .cloned()
                    .or(constant)
                    .ok_or_else(|| {
                        let hint = suggest(name, self.vars.keys().map(String::as_str));
                        ScriptError(format!("unknown variable '{name}'{hint}"))
                    })
            }
            Expr::List(items) => Ok(Value::List(items.iter().map(|e| self.expr(e)).collect::<Result<_>>()?)),
            Expr::Index(list, index) => match (self.expr(list)?, self.expr(index)?) {
                (Value::List(items), Value::Num(n)) => {
                    let item = if n >= 0.0 && n.fract() == 0.0 { items.get(n as usize) } else { None };
                    item.cloned().ok_or_else(|| ScriptError(format!("there is no item {n} in a list of {}", items.len())))
                }
                (l, i) => Err(ScriptError(format!("expected list[number], got {l:?}[{i:?}]"))),
            },
            Expr::Named { name, value } => Ok(Value::Named(name.clone(), Box::new(self.expr(value)?))),
            Expr::Member { .. } => Err(ScriptError("member access must be a call, e.g. studio.play(...)".into())),
            Expr::Neg(inner) => match self.expr(inner)? {
                Value::Num(n) => Ok(Value::Num(-n)),
                other => Err(ScriptError(format!("cannot negate {other:?}"))),
            },
            // The right side runs only when it matters.
            Expr::Binary { op, left, right } if op == "and" || op == "or" => {
                let l = self.truth(left)?;
                let result = if l == (op == "or") { l } else { self.truth(right)? };
                Ok(Value::Num(f64::from(u8::from(result))))
            }
            Expr::Binary { op, left, right } => {
                let l = self.expr(left)?;
                let r = self.expr(right)?;
                let yes = |b: bool| Ok(Value::Num(f64::from(u8::from(b))));
                match (op.as_str(), l, r) {
                    ("==", l, r) => yes(l == r),
                    ("!=", l, r) => yes(l != r),
                    ("<", Value::Num(a), Value::Num(b)) => yes(a < b),
                    ("<=", Value::Num(a), Value::Num(b)) => yes(a <= b),
                    (">", Value::Num(a), Value::Num(b)) => yes(a > b),
                    (">=", Value::Num(a), Value::Num(b)) => yes(a >= b),
                    ("+", Value::Str(a), Value::Str(b)) => Ok(Value::Str(a + &b)),
                    ("+", Value::Str(a), Value::Num(b)) => Ok(Value::Str(format!("{a}{}", fmt_num(b)))),
                    ("+", Value::Num(a), Value::Str(b)) => Ok(Value::Str(format!("{}{b}", fmt_num(a)))),
                    ("+", Value::Num(a), Value::Num(b)) => Ok(self.num(a + b)),
                    ("-", Value::Num(a), Value::Num(b)) => Ok(self.num(a - b)),
                    ("*", Value::Num(a), Value::Num(b)) => Ok(self.num(a * b)),
                    ("/", Value::Num(a), Value::Num(b)) => Ok(self.num(a / b)),
                    ("%", Value::Num(a), Value::Num(b)) => Ok(self.num(a % b)),
                    (op, l, r) => Err(ScriptError(format!("bad operands for '{op}': {l:?} and {r:?}"))),
                }
            }
            Expr::Call { callee, args } => {
                self.tick()?;
                let arg_values: Vec<Value> = args.iter().map(|a| self.expr(a)).collect::<Result<_>>()?;
                match &**callee {
                    Expr::Var(name) if name == "ClickNMixStudio" || name == "Studio" => {
                        Ok(Value::Object("studio".into()))
                    }
                    Expr::Var(name) if name == "range" => {
                        let (start, end) = match arg_values.len() {
                            1 => (0.0, arg_values[0].as_f32()?),
                            _ => (arg_values[0].as_f32()?, arg_values[1].as_f32()?),
                        };
                        if end - start > MAX_RANGE {
                            return Err(ScriptError(format!("range is limited to {MAX_RANGE} items")));
                        }
                        let mut items = Vec::new();
                        let mut v = start;
                        while v < end {
                            items.push(Value::Num(v as f64));
                            v += 1.0;
                        }
                        Ok(Value::List(items))
                    }
                    Expr::Var(name) if ["sin", "cos", "abs", "sqrt"].contains(&name.as_str()) => {
                        let x = arg_values.first().ok_or_else(|| ScriptError(format!("{name}(x)")))?.as_f32()? as f64;
                        let y = match name.as_str() {
                            "sin" if self.api.is_content => (x as f32).sin().into(),
                            "cos" if self.api.is_content => (x as f32).cos().into(),
                            "sin" => x.sin(),
                            "cos" => x.cos(),
                            "abs" => x.abs(),
                            _ => x.sqrt(),
                        };
                        Ok(self.num(y))
                    }
                    Expr::Var(name) if parts::FUNCTIONS.contains(&name.as_str()) => {
                        parts::call(&mut self.api, name, &arg_values)
                    }
                    Expr::Var(name) if name == "include" => {
                        if !self.may_include && !self.api.is_content {
                            return Err(ScriptError("include is not allowed here".into()));
                        }
                        // include("killer/characters/watermelon_hero.killer")
                        let rel = arg_values.first().ok_or_else(|| ScriptError("include(path)".into()))?.as_str()?;
                        let path = self.base_dir.join(&rel);
                        let source = if self.api.is_content {
                            content::text(&rel)?
                        } else {
                            std::fs::read_to_string(&path).map_err(|e| ScriptError(format!("include {rel}: {e}")))?
                        };
                        let program = Parser::new(&source).and_then(|mut p| p.parse_program()).map_err(|e| {
                            self.located = true;
                            ScriptError(format!("{rel}, {}", e.0))
                        })?;
                        let outer = std::mem::replace(&mut self.file, rel.clone());
                        let saved = self.base_dir.clone();
                        if let Some(parent) = path.parent() {
                            self.base_dir = parent.to_path_buf();
                        }
                        let result = self.run(&program);
                        self.base_dir = saved;
                        result?;
                        self.file = outer;
                        Ok(Value::None)
                    }
                    Expr::Member { object, name } => {
                        let obj = self.expr(object)?;
                        match obj {
                            Value::Object(kind) => self.api.call(&kind, name, &arg_values),
                            Value::Part(p) if name == "part" => parts::add_part(&mut self.api, &p, &arg_values),
                            other => Err(ScriptError(format!("cannot call method on {other:?}"))),
                        }
                    }
                    Expr::Var(name) if timeline::WORDS.contains(&name.as_str()) => {
                        Err(ScriptError(format!("write '{name} ...' without brackets")))
                    }
                    Expr::Var(name) if self.host.is_some() => {
                        let host = self.host.as_mut().expect("checked");
                        host.call(name, &arg_values)
                            .unwrap_or_else(|| Err(ScriptError(format!("unknown function '{name}'"))))
                    }
                    other => Err(ScriptError(format!("unsupported call: {other:?}"))),
                }
            }
        }
    }
}

/// Runs a Killer Studio script and returns the movie plan it describes.
pub fn run_killer_script(source: &str) -> Result<MoviePlan> {
    run_killer_script_in(source, std::path::Path::new("."))
}

/// Runs a Killer script; `include(...)` paths resolve from `base_dir`.
pub fn run_killer_script_in(source: &str, base_dir: &std::path::Path) -> Result<MoviePlan> {
    let plan = run_plan(source, Some(base_dir))?;
    if plan.segments.is_empty() && plan.stage.is_empty() {
        return Err(ScriptError(
            "script has no studio.play(...) segments — nothing to render".into(),
        ));
    }
    Ok(plan)
}

/// Runs a script that only describes a [`stage`]. It cannot include files.
pub fn run_killer_stage(source: &str) -> Result<stage::StageDef> {
    Ok(run_plan(source, None)?.stage)
}

fn run_plan(source: &str, base_dir: Option<&std::path::Path>) -> Result<MoviePlan> {
    if base_dir.is_some() {
        content::check()?;
    }
    let mut api = interpret(source, "", base_dir, false, HashMap::new(), None)?;
    api.plan.stage = api.stage.stage;
    Ok(api.plan)
}

/// `file` is the name used in error messages; empty for the main script.
pub(crate) fn interpret(
    source: &str,
    file: &str,
    base_dir: Option<&std::path::Path>,
    is_content: bool,
    vars: HashMap<String, Value>,
    host: Option<Box<dyn Host>>,
) -> Result<PlanBuilder> {
    let named = |e: ScriptError| if file.is_empty() { e } else { ScriptError(format!("{file}, {}", e.0)) };
    let program = Parser::new(source).and_then(|mut p| p.parse_program()).map_err(named)?;
    let plan = if base_dir.is_some() { content::film()? } else { MoviePlan::default() };
    let mut interp = Interpreter {
        vars,
        api: PlanBuilder {
            plan,
            stage: Default::default(),
            lod: 2,
            camera_angle: 0.0,
            camera_radius: 7.5,
            camera_target: (0.0, 1.6),
            background: "magic_forest".into(),
            scene: None,
            own_lights: false,
            presets: Vec::new(),
            colors: Vec::new(),
            surfaces: Vec::new(),
            world_presets: world::Presets::default(),
            is_content,
        },
        base_dir: base_dir.map(|d| d.to_path_buf()).unwrap_or_default(),
        may_include: base_dir.is_some(),
        file: file.into(),
        located: false,
        host,
    };
    interp.run(&program)?;
    Ok(interp.api)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEMO: &str = r#"
        // Watermelon superhero movie, written in Killer.
        let studio = ClickNMixStudio()
        studio.title("Watermelon Superhero")
        studio.environment("magic_forest")
        let hero = studio.watermelon_hero()
        hero.cape("red")
        studio.camera("cinematic", 7.5)
        studio.play(hero, "idle", 1.0, "I am Watermelon Hero!")
        studio.orbit(35)
        studio.play(hero, "jump", 1.0)
        studio.play(hero, "flying_kick", 1.2, "Flying kick!")
        studio.orbit(-35)
        studio.play(hero, "superhero_landing", 1.4)
        studio.play(hero, "dance", 2.0, "Yummy yummy!")
        studio.render_movie("output", 90)
    "#;

    #[test]
    fn parses_and_builds_plan() {
        let plan = run_killer_script(DEMO).unwrap();
        assert_eq!(plan.title, "Watermelon Superhero");
        assert_eq!(plan.segments.len(), 5);
        assert_eq!(plan.frames, 90);
        assert!((plan.total_seconds() - 6.6).abs() < 0.01);
        assert_eq!(plan.segments[2].clip, "flying_kick");
        assert!(plan.segments[1].camera_to > 0.5);
    }

    #[test]
    fn locate_maps_time_to_segment() {
        let plan = run_killer_script(DEMO).unwrap();
        let (seg, _local) = plan.locate(2.5).unwrap();
        assert_eq!(seg, 2);
    }

    #[test]
    fn errors_are_clear() {
        assert!(run_killer_script("studio.play(hero, \"nope\", 1.0)").is_err());
        assert!(run_killer_script("let x = ").is_err());
        assert!(run_killer_script("studio.title(\"x\")").is_err()); // no segments
    }

    #[test]
    fn errors_name_the_line_and_suggest_a_name() {
        let error = |src: &str| run_killer_script(src).unwrap_err().0;
        assert_eq!(
            error("let studio = Studio()\n\nstudio.enviroment(\"x\")"),
            "line 3: unknown Studio call studio.enviroment(), did you mean 'environment'?"
        );
        assert_eq!(error("let hero = 1\nlet b = hera"), "line 2: unknown variable 'hera', did you mean 'hero'?");
        assert_eq!(error("let a = 1\nlet b = = 2"), "line 2: expected expression, found Some(Equals)");
        assert_eq!(error("\n\"open"), "line 2: unterminated string");
        assert!(error("for i in range(3) {\n  let a = i\n  let b = zzzzzz\n}").starts_with("line 3: "));
        assert!(!error("studio.zzzzzz()").contains("did you mean"));
    }

    #[test]
    fn lists_named_arguments_and_booleans() {
        // A list drives a loop; true counts as 1.
        let plan = run_killer_script(
            "let studio = Studio()
             let hero = studio.character(\"H\")
             for s in [0.5, 1 + 1, true,] { studio.play(hero, \"idle\", s) }",
        )
        .unwrap();
        let seconds: Vec<f32> = plan.segments.iter().map(|s| s.seconds).collect();
        assert_eq!(seconds, [0.5, 2.0, 1.0]);
        // Named arguments parse, and a call without them says so.
        let e = run_killer_script("let studio = Studio()\nstudio.lens(mm = 50)").unwrap_err().0;
        assert!(e.starts_with("line 2: expected number, got Named(\"mm\""), "{e}");
        assert!(run_killer_script("let a = [1, 2").is_err());
        for deep in ["(", "[", "-", "{"] {
            let e = run_killer_script(&format!("let a = 1\n{}", deep.repeat(50_000))).unwrap_err().0;
            assert!(e.contains("levels deep"), "{e}");
        }
        // An old script may use `true` as its own name.
        assert!(run_killer_script("let true = \"x\"\nlet b = true + \"y\"\nlet c = -true").is_err());
    }

    #[test]
    fn if_else_and_comparisons() {
        let at = |src: &str| {
            let s = run_killer_stage(&format!("let r = 0\n{src}\nstudio.group(\"g\", at = [r, 0, 0])"));
            s.unwrap_or_else(|e| panic!("{src}: {e}")).nodes[0].position[0]
        };
        assert_eq!(at("if 2 > 1 { r = 5 }"), 5.0);
        assert_eq!(at("if 2 < 1 { r = 5 } else if 1 == 1 { r = 6 } else { r = 7 }"), 6.0);
        assert_eq!(at("for i in range(10) { if i % 3 == 0 and i != 3 or i >= 9 { r = r + i } }"), 15.0);
        assert_eq!(at("if \"a\" == \"a\" r = 1"), 1.0);
        assert_eq!(at("if false and missing { r = 1 } else { r = 2 }"), 2.0, "the right side is not looked at");
        assert_eq!(at("let if = 3\nif = 4\nlet or = 1\nor = 2\nr = or"), 2.0, "old names stay usable");
        let e = run_killer_stage("if \"a\" { }").unwrap_err().0;
        assert_eq!(e, "line 1: expected true or false, got Str(\"a\")");
        assert!(run_killer_stage("if 1 ! 2 { }").is_err());
    }

    #[test]
    fn errors_in_included_files_name_the_file() {
        let dir = std::env::temp_dir().join(format!("killer-include-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.killer"), "let x = 1\nlet y = nope").unwrap();
        std::fs::write(dir.join("b.killer"), "\nlet = 1").unwrap();
        let run = |src: &str| run_killer_script_in(src, &dir).unwrap_err().0;
        assert_eq!(run("\ninclude(\"a.killer\")"), "a.killer, line 2: unknown variable 'nope'");
        assert_eq!(run("include(\"b.killer\")"), "b.killer, line 2: expected variable name, found Some(Equals)");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn character_and_clips_defined_in_killer() {
        let src = r#"
            let studio = ClickNMixStudio()
            let hero = studio.character("WatermelonHero")
            hero.part("WatermelonHero", "Body", "sphere", 1.05, "green", 0, 1.75, 0)
            hero.part("WatermelonHero", "Cape", "box", 1.5, "red", 0, 1.55, -0.78)
            hero.clip("jump", 1.0)
            hero.key("jump", "Body", 0.0, 0, 0, 0, 0, 0, 0)
            hero.key("jump", "Body", 0.55, 0, 1.55, 0, 0, 0, 0)
            studio.play(hero, "jump", 1.0)
            studio.render_movie("output", 30)
        "#;
        let plan = run_killer_script(src).unwrap();
        assert_eq!(plan.hero, "WatermelonHero");
        assert!(plan.character("WatermelonHero").unwrap().node.find("Body").is_some());
        assert!(plan.clip("jump").is_some());
        let scene = plan.build_scene();
        assert!(scene.root.find("WatermelonHero").is_some());
    }

    #[test]
    fn killer_loops_and_arithmetic() {
        let src = r#"
            let studio = ClickNMixStudio()
            let hero = studio.character("Cluster")
            hero.part("Cluster", "Body", "sphere", 0.01, "grape", 0, 1.8, 0)
            for row in range(0, 3) {
                for col in range(0, 4) {
                    hero.part("Body", "Grape" + row + "_" + col, "sphere", 0.3,
                              "grape", (col - 1.5) * 0.5, 0.6 - row * 0.45, 0.3)
                }
            }
            hero.clip("idle", 1.0)
            studio.play(hero, "idle", 1.0)
        "#;
        let plan = run_killer_script(src).unwrap();
        let body = plan.character("Cluster").unwrap().node.find("Body").unwrap();
        assert_eq!(body.children.len(), 12);
    }

    #[test]
    fn advanced_fruit_heroes_team() {
        // The real Killer character files + team movie script.
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content");
        let script = std::fs::read_to_string(root.join("examples/fruit_heroes.killer")).unwrap();
        let plan = run_killer_script_in(&script, &root.join("examples")).unwrap();
        let names: Vec<&str> = plan.characters.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["GrapesHero", "WatermelonFighter", "BananaNinja", "StrawberryHero"]);
        // Signature costume parts per hero.
        let parts = |hero: &str| {
            let node = &plan.character(hero).unwrap().node;
            ["Body", "LeftArm", "RightArm", "LeftLeg", "RightLeg"]
                .iter().all(|p| node.find(p).is_some())
        };
        for hero in names.iter() {
            assert!(parts(hero), "{hero} rig");
            assert!(plan.character(hero).unwrap().node.count_nodes() > 35, "{hero} detail");
        }
        assert!(plan.character("GrapesHero").unwrap().node.find("LensLeft").is_some());
        assert!(plan.character("GrapesHero").unwrap().node.find("LeftThumb").is_some());
        assert!(plan.character("WatermelonFighter").unwrap().node.find("LeftWristband").is_some());
        assert!(plan.character("WatermelonFighter").unwrap().node.find("SashTail0").is_some());
        assert!(plan.character("BananaNinja").unwrap().node.find("Headband").is_some());
        assert!(plan.character("BananaNinja").unwrap().node.find("BandTail0").is_some());
        assert!(plan.character("StrawberryHero").unwrap().node.find("Cape").is_some());
        assert!(plan.character("StrawberryHero").unwrap().node.find("Seed0_0").is_some());
        // Hero clips + team finale with simultaneous poses.
        for (hero, clip) in [
            ("GrapesHero", "thumbs_up"),
            ("WatermelonFighter", "flex"),
            ("BananaNinja", "ninja_stance"),
            ("BananaNinja", "ninja_kick"),
            ("StrawberryHero", "cape_landing"),
        ] {
            assert!(plan.clip_for(hero, clip).is_some(), "{hero} {clip}");
        }
        let finale = plan.segments.last().unwrap();
        assert_eq!(finale.also.len(), 3);
        // Quality pass: studio backdrops per shot + hero/team posters.
        assert_eq!(plan.segments[0].background, "purple");
        assert_eq!(finale.background, "team");
        assert_eq!(plan.posters.len(), 5);
        assert_eq!(plan.posters[0].file, "poster_grapes.png");
        assert_eq!(plan.posters[0].background, "purple");
        assert_eq!((plan.posters[0].width, plan.posters[0].height), (1080, 1350));
        assert!(plan.posters[4].hero.is_none());
        assert!(backdrop_scene("purple").studio_backdrop);
        let scene = plan.build_scene();
        for hero in names {
            assert!(scene.root.find(hero).is_some());
        }
    }

    #[test]
    fn fruit_wars_milestone_01() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content");
        let script = std::fs::read_to_string(root.join("examples/fruit_wars_ep01.killer")).unwrap();
        let plan = run_killer_script_in(&script, &root.join("examples")).unwrap();
        let names: Vec<&str> = plan.characters.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["AppleKing", "DarkKing"]);
        let apple = &plan.character("AppleKing").unwrap().node;
        for part in ["Body", "Crown", "SolarBlade", "BladeGlow", "Cape", "ChestArmor", "SolarAura"] {
            assert!(apple.find(part).is_some(), "AppleKing {part}");
        }
        let dark = &plan.character("DarkKing").unwrap().node;
        for part in ["Body", "VoidStaff", "VoidOrb", "Portal", "Cape", "ChestArmor", "VoidAura"] {
            assert!(dark.find(part).is_some(), "DarkKing {part}");
        }
        assert!(apple.count_nodes() > 60 && dark.count_nodes() > 60);
        for (hero, clip) in [
            ("AppleKing", "hero_stance"), ("AppleKing", "skyfall_strike"),
            ("AppleKing", "solar_explosion"), ("DarkKing", "portal_emerge"),
            ("DarkKing", "void_storm"), ("DarkKing", "shadow_devastation"),
        ] {
            assert!(plan.clip_for(hero, clip).is_some(), "{hero} {clip}");
        }
        // Storyboard: castle reveal -> tower -> portal -> face-off ->
        // energy attack -> skyfall leap.
        assert_eq!(plan.segments.len(), 6);
        assert!(plan.segments.iter().all(|s| s.background == "dark_castle"));
        assert_eq!(plan.posters.len(), 3);
        assert_eq!(plan.posters[0].file, "poster_apple_king.png");
        assert_eq!(plan.posters[1].file, "poster_dark_king.png");
        assert_eq!(plan.posters[2].file, "fruit_wars_faceoff.png");
        assert_eq!(plan.posters[2].also.len(), 1);
        assert!(backdrop_scene("dark_castle").root.find("DarkCastle").is_some());
    }


    #[test]
    fn framework_kings2_and_vfx_api() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content");
        let script = std::fs::read_to_string(root.join("examples/fruit_wars2.killer")).unwrap();
        let plan = run_killer_script_in(&script, &root.join("examples")).unwrap();
        let names: Vec<&str> = plan.characters.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["AppleKing2", "DarkKing2"]);
        for hero in names {
            let c = plan.character(hero).unwrap();
            assert!(c.rig.is_humanoid(), "{hero} rig");
            for part in ["Body","Crown","Weapon","ChestArmor","LeftEye","Mouth","Cape","Aura"] {
                assert!(c.node.find(part).is_some(), "{hero} {part}");
            }
            for clip in ["idle","poster","walk","run","jump","attack","defend"] {
                assert!(plan.clip_for(hero, clip).is_some(), "{hero} {clip}");
            }
        }
        assert_eq!(plan.character("AppleKing2").unwrap().config.body, "apple");
        assert_eq!(plan.character("DarkKing2").unwrap().config.weapon, "void_staff");
        assert!(plan.character("DarkKing2").unwrap().node.find("Scale0").is_some());
        // hero.vfx x2 + studio.vfx x2, all presets valid, scene builds.
        assert_eq!(plan.vfx.len(), 4);
        let scene = plan.build_scene();
        assert!(scene.root.find("VFX_solar_sword").is_some());
        assert!(scene.root.find("VFX_void_portal").is_some());
        assert!(scene.root.find("VFX_lightning").is_some());
        assert!(scene.root.find("VFX_shockwave").is_some());
        // Bad config / preset are clear Killer errors.
        let bad = "let h = studio.character(\"X\")\nh.config(\"body\", \"banana\")\nstudio.play(h, \"idle\", 1.0)";
        assert!(run_killer_script(bad).is_err());
        let bad2 = "let h = studio.character(\"X\")\nh.vfx(\"nope\", 1, 0, 1.0)\nstudio.play(h, \"idle\", 1.0)";
        assert!(run_killer_script(bad2).is_err());
    }

    #[test]
    fn battle10s_physics_camera_composite_api() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content");
        let script = std::fs::read_to_string(
            root.join("examples/fruit_wars_battle10s.killer")).unwrap();
        let plan = run_killer_script_in(&script, &root.join("examples")).unwrap();
        assert!((plan.total_seconds() - 10.0).abs() < 0.01,
                "10s battle: {}", plan.total_seconds());
        assert_eq!(plan.cloths.len(), 2);
        assert_eq!(plan.debris.len(), 3);
        assert_eq!(plan.shakes.len(), 3);
        assert!(plan.vfx.len() >= 10, "vfx timeline {}", plan.vfx.len());
        let path = plan.camera_path.as_ref().expect("camera path");
        assert_eq!(path.keys.len(), 6);
        assert!((path.sample(0.0).unwrap().lens_mm - 24.0).abs() < 0.1);
        assert!(path.sample(5.6).unwrap().lens_mm > 70.0, "85mm close-up");
        assert!(plan.composite.fog > 0.0 && plan.composite.grain > 0.0);
        assert!(plan.segments.iter().all(|s| s.caption.is_some()));
        // Clear errors for bad physics/lens values.
        assert!(run_killer_script(
            "studio.physics(99)\nstudio.play(studio.watermelon_hero(), \"idle\", 1.0)").is_err());
        assert!(run_killer_script(
            "studio.lens(4)\nstudio.play(studio.watermelon_hero(), \"idle\", 1.0)").is_err());
    }

    #[test]
    fn killer_facial_gaze_ik_state_api() {
        let script = r#"
            let studio = ClickNMixStudio()
            studio.title("API")
            let hero = studio.character("Hero")
            hero.expression("laugh")
            hero.blendshape("blink", 0.4)
            hero.gaze(0.6, -0.3)
            hero.clip("reach", 1.0)
            hero.ik("reach", "LeftThigh", "LeftShin", 0.5, 0.46, 0.38, 0.70, 20)
            hero.state("walk")
            hero.state("jump")
            hero.state("fall")
            hero.state("land")
            studio.play(hero, "reach", 1.0)
            studio.render_movie("output", 12)
        "#;
        let plan = run_killer_script(script).unwrap();
        let hero = plan.character("Hero").unwrap();
        assert_eq!(hero.expression, "laugh");
        assert!((hero.facial.get("smile") - 1.0).abs() < 1e-6);
        assert!((hero.facial.get("blink") - 0.4).abs() < 1e-6);
        assert_eq!(hero.facial.gaze, (0.6, -0.3));
        let clip = plan.clip_for("Hero", "reach").unwrap();
        assert_eq!(clip.tracks.len(), 2);
        assert!(clip.tracks.iter().all(|t| t.keys.iter().all(|k| k.rotation.x.is_finite())));
        assert_eq!(hero.state_machine.current, AnimState::Land);
        // Invalid transition + unknown channel are Killer errors.
        assert!(run_killer_script(&script.replace("hero.state(\"fall\")", "hero.state(\"walk\")")).is_err());
        assert!(run_killer_script(&script.replace("\"blink\"", "\"nope\"")).is_err());
    }

    #[test]
    fn scene_builds_with_hero() {
        let plan = run_killer_script(DEMO).unwrap();
        let scene = plan.build_scene();
        assert!(scene.root.find("WatermelonHero").is_some());
    }
    #[test]
    fn grape2_benchmark_rig_pbr_expressions() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("content");
        let script = std::fs::read_to_string(root.join("examples/grape2_benchmark.killer")).unwrap();
        let plan = run_killer_script_in(&script, &root.join("examples")).unwrap();
        let grape = plan.character("Grape2").unwrap();
        assert!(grape.rig.is_humanoid(), "bones: {:?}", grape.rig.bones.iter().map(|b| &b.name).collect::<Vec<_>>());
        assert!((grape.rig.weight_of("Grape4_1") - 1.0).abs() < 1e-4);
        for part in ["LeftIris","LeftPupil","LeftCornea","LeftLid","LeftBrow","LensLeft","Mouth","Leaf0"] {
            assert!(grape.node.find(part).is_some(), "{part}");
        }
        let skin = grape.node.find("Grape2_1").unwrap().material.unwrap();
        assert!(skin.variation > 0.12 && skin.normal_strength > 0.2 && skin.subsurface > 0.4);
        for clip in ["walk","jump","poster","expr_happy","expr_determined","expr_surprised","expr_laugh"] {
            assert!(plan.clip_for("Grape2", clip).is_some(), "{clip}");
        }
        assert_eq!(plan.posters[0].file, "grape2_benchmark.png");
        assert!(plan.posters[0].hidden.contains(&"LensLeft".to_string()));
        assert!(plan.posters[1].hidden.is_empty());
    }
}
