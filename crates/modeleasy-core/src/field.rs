//! Campos: expresiones que dan un número o un vector en cada punto de la
//! malla (vértice, esquina, cara o punto de la superficie). Son el grafo de
//! nodos de ModelEasy escrito como texto: cada función es un nodo y sus
//! argumentos, las conexiones (`mix(0.2, 1, smoothstep(0.6, 0.9, n.y))`).
//!
//! Los leen `displace`, `scatter`, `mask` y `paint` (`field`) y las
//! selecciones (`field`). Aquí están el lenguaje, la comprobación de tipos y
//! la evaluación; `modeleasy-geom` da las entradas de cada punto.

use std::borrow::Cow;

use glam::DVec3;
use schemars::{json_schema, JsonSchema, Schema, SchemaGenerator};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value as Json;

/// Un campo tal como se escribe: `"fbm(p * 4) * 0.05"`. En JSON, un texto o
/// un número (campo constante). Puede guardar un texto que no se entiende:
/// el error sale al compilarlo (al evaluar la op).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Field(pub String);

impl Field {
    pub fn new(source: impl Into<String>) -> Field {
        Field(source.into())
    }

    pub fn source(&self) -> &str {
        &self.0
    }

    /// Comprueba la sintaxis y los tipos (sin las máscaras, que dependen de
    /// la malla) y devuelve el tipo del resultado.
    pub fn check(&self) -> Result<Kind, String> {
        let expr = parse(&self.0)?;
        kind_of(&expr, &|_| Some(0))
    }

    /// Prepara el campo para evaluarlo: resuelve las máscaras por nombre y
    /// fija la caja de la malla.
    pub fn compile(&self, env: &Env) -> Result<Program, String> {
        let expr = parse(&self.0)?;
        let lookup = |name: &str| env.masks.iter().position(|m| m == name);
        let kind = kind_of(&expr, &lookup)?;
        let mut reads = Reads::default();
        let root = lower(expr, env, &mut reads);
        Ok(Program { root, kind, reads })
    }
}

impl Serialize for Field {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Field {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        match Json::deserialize(d)? {
            Json::String(s) => Ok(Field(s)),
            Json::Number(n) => Ok(Field(n.to_string())),
            other => Err(D::Error::custom(format!("campo inválido {other}: usa un texto (\"0.1 * noise(p)\") o un número"))),
        }
    }
}

impl JsonSchema for Field {
    fn schema_name() -> Cow<'static, str> {
        "Field".into()
    }

    fn json_schema(_: &mut SchemaGenerator) -> Schema {
        json_schema!({
            "type": ["string", "number"],
            "description": "Campo: expresión por punto (op_doc fields), p. ej. \"0.05 * fbm(p * 4)\""
        })
    }
}

/// Tipo de un valor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Number,
    Vector,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Number => "un número",
            Kind::Vector => "un vector",
        }
    }
}

/// Un valor del campo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Vector(DVec3),
}

impl Value {
    /// El número (de un vector, su x; no pasa con un programa comprobado).
    pub fn number(self) -> f64 {
        match self {
            Value::Number(x) => x,
            Value::Vector(v) => v.x,
        }
    }

    /// El vector (un número, repetido en los tres ejes).
    pub fn vector(self) -> DVec3 {
        match self {
            Value::Number(x) => DVec3::splat(x),
            Value::Vector(v) => v,
        }
    }
}

/// Lo que se sabe de la malla al compilar.
#[derive(Clone, Debug, Default)]
pub struct Env {
    /// Nombres de las máscaras (`mask("nombre")`), por canal.
    pub masks: Vec<String>,
    /// Caja de la malla (`bbox_min`, `bbox_max`, `rel`).
    pub bbox: (DVec3, DVec3),
}

/// Entradas de un punto.
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs {
    /// Posición en los ejes del objeto.
    pub p: DVec3,
    /// Normal (unitaria).
    pub n: DVec3,
    /// UV (z = 0); 0 sin UV.
    pub uv: DVec3,
    /// Color por vértice lineal (1 sin color).
    pub color: DVec3,
    /// Valor de cada máscara (por canal).
    pub mask: [f64; 4],
}

/// Qué entradas lee un programa (para no calcular las demás).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reads {
    pub normal: bool,
    pub uv: bool,
    pub color: bool,
    pub mask: bool,
}

/// Un campo compilado.
#[derive(Clone, Debug)]
pub struct Program {
    root: Node,
    kind: Kind,
    reads: Reads,
}

impl Program {
    pub fn kind(&self) -> Kind {
        self.kind
    }

    pub fn reads(&self) -> Reads {
        self.reads
    }

    /// Valor en un punto (los resultados no finitos se cambian por 0).
    pub fn eval(&self, at: &Inputs) -> Value {
        match eval(&self.root, at) {
            Value::Number(x) => Value::Number(finite(x)),
            Value::Vector(v) => Value::Vector(DVec3::new(finite(v.x), finite(v.y), finite(v.z))),
        }
    }

    /// El número en un punto (para campos de tipo número).
    pub fn number(&self, at: &Inputs) -> f64 {
        self.eval(at).number()
    }

    /// Exige un tipo concreto, con un error que nombra el campo.
    pub fn expect(self, what: &str, kind: Kind) -> Result<Program, String> {
        if self.kind == kind {
            Ok(self)
        } else {
            Err(format!("{what} debe dar {} y da {}", kind.name(), self.kind.name()))
        }
    }
}

fn finite(x: f64) -> f64 {
    if x.is_finite() {
        x
    } else {
        0.0
    }
}

// ---------- Análisis ----------

#[derive(Clone, Debug, PartialEq)]
enum Token {
    Num(f64),
    Ident(String),
    Str(String),
    Sym(&'static str),
    End,
}

fn tokens(src: &str) -> Result<Vec<(Token, usize)>, String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let at = i + 1;
        if c.is_whitespace() {
            i += 1;
        } else if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    i = j;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            let text: String = chars[start..i].iter().collect();
            let x = text.parse::<f64>().map_err(|_| format!("número mal escrito '{text}' en la posición {at}"))?;
            out.push((Token::Num(x), at));
        } else if c.is_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push((Token::Ident(chars[start..i].iter().collect()), at));
        } else if c == '"' || c == '\'' {
            let end = chars[i + 1..].iter().position(|&d| d == c).ok_or(format!("falta cerrar el texto de la posición {at}"))?;
            out.push((Token::Str(chars[i + 1..i + 1 + end].iter().collect()), at));
            i += end + 2;
        } else {
            let two: String = chars[i..(i + 2).min(chars.len())].iter().collect();
            let sym = ["<=", ">=", "==", "!="].into_iter().find(|s| *s == two);
            let sym = match sym {
                Some(s) => s,
                None => match c {
                    '+' => "+",
                    '-' => "-",
                    '*' => "*",
                    '/' => "/",
                    '^' => "^",
                    '(' => "(",
                    ')' => ")",
                    ',' => ",",
                    '.' => ".",
                    '<' => "<",
                    '>' => ">",
                    _ => return Err(format!("no se entiende '{c}' en la posición {at}")),
                },
            };
            i += sym.len();
            out.push((Token::Sym(sym), at));
        }
    }
    out.push((Token::End, chars.len() + 1));
    Ok(out)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
}

/// Árbol tal como se escribió (con la posición de cada nodo para los errores).
#[derive(Clone, Debug)]
enum Expr {
    Num(f64),
    Var(String, usize),
    Mask(String, usize),
    Neg(Box<Expr>),
    Bin(Bin, Box<Expr>, Box<Expr>, usize),
    Call(String, Vec<Expr>, usize),
    Component(Box<Expr>, usize, usize),
}

struct Parser {
    toks: Vec<(Token, usize)>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.toks[self.i].0
    }

    fn at(&self) -> usize {
        self.toks[self.i].1
    }

    fn next(&mut self) -> Token {
        let t = self.toks[self.i].0.clone();
        if self.i + 1 < self.toks.len() {
            self.i += 1;
        }
        t
    }

    fn eat(&mut self, sym: &str) -> bool {
        if *self.peek() == Token::Sym(match_sym(sym)) {
            self.next();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, sym: &'static str) -> Result<(), String> {
        if self.eat(sym) {
            Ok(())
        } else {
            Err(format!("falta '{sym}' en la posición {} ({})", self.at(), describe(self.peek())))
        }
    }

    fn comparison(&mut self) -> Result<Expr, String> {
        let left = self.additive()?;
        let op = match self.peek() {
            Token::Sym("<") => Bin::Lt,
            Token::Sym(">") => Bin::Gt,
            Token::Sym("<=") => Bin::Le,
            Token::Sym(">=") => Bin::Ge,
            Token::Sym("==") => Bin::Eq,
            Token::Sym("!=") => Bin::Ne,
            _ => return Ok(left),
        };
        let at = self.at();
        self.next();
        let right = self.additive()?;
        Ok(Expr::Bin(op, Box::new(left), Box::new(right), at))
    }

    fn additive(&mut self) -> Result<Expr, String> {
        let mut left = self.multiplicative()?;
        loop {
            let op = match self.peek() {
                Token::Sym("+") => Bin::Add,
                Token::Sym("-") => Bin::Sub,
                _ => return Ok(left),
            };
            let at = self.at();
            self.next();
            let right = self.multiplicative()?;
            left = Expr::Bin(op, Box::new(left), Box::new(right), at);
        }
    }

    fn multiplicative(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        loop {
            let op = match self.peek() {
                Token::Sym("*") => Bin::Mul,
                Token::Sym("/") => Bin::Div,
                _ => return Ok(left),
            };
            let at = self.at();
            self.next();
            let right = self.unary()?;
            left = Expr::Bin(op, Box::new(left), Box::new(right), at);
        }
    }

    fn unary(&mut self) -> Result<Expr, String> {
        if self.eat("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.eat("+") {
            return self.unary();
        }
        self.power()
    }

    fn power(&mut self) -> Result<Expr, String> {
        let base = self.postfix()?;
        if *self.peek() == Token::Sym("^") {
            let at = self.at();
            self.next();
            let exp = self.unary()?;
            return Ok(Expr::Bin(Bin::Pow, Box::new(base), Box::new(exp), at));
        }
        Ok(base)
    }

    fn postfix(&mut self) -> Result<Expr, String> {
        let mut e = self.primary()?;
        while *self.peek() == Token::Sym(".") {
            let at = self.at();
            self.next();
            let axis = match self.next() {
                Token::Ident(s) => match s.as_str() {
                    "x" | "r" | "u" => 0,
                    "y" | "g" | "v" => 1,
                    "z" | "b" => 2,
                    other => return Err(format!("componente '.{other}' en la posición {at}: usa .x, .y o .z")),
                },
                t => return Err(format!("falta el componente tras '.' en la posición {at} ({})", describe(&t))),
            };
            e = Expr::Component(Box::new(e), axis, at);
        }
        Ok(e)
    }

    fn primary(&mut self) -> Result<Expr, String> {
        let at = self.at();
        match self.next() {
            Token::Num(x) => Ok(Expr::Num(x)),
            Token::Sym("(") => {
                let e = self.comparison()?;
                self.expect(")")?;
                Ok(e)
            }
            Token::Ident(name) => {
                if !self.eat("(") {
                    return Ok(Expr::Var(name, at));
                }
                if name == "mask" {
                    let mask = match self.next() {
                        Token::Str(s) => s,
                        t => return Err(format!("mask lleva el nombre entre comillas: mask(\"musgo\") (posición {at}, {})", describe(&t))),
                    };
                    self.expect(")")?;
                    return Ok(Expr::Mask(mask, at));
                }
                let mut args = Vec::new();
                if !self.eat(")") {
                    loop {
                        args.push(self.comparison()?);
                        if self.eat(")") {
                            break;
                        }
                        if !self.eat(",") {
                            return Err(format!(
                                "falta ')' o ',' en la posición {} ({}) para cerrar {name}( de la posición {at}",
                                self.at(),
                                describe(self.peek())
                            ));
                        }
                    }
                }
                Ok(Expr::Call(name, args, at))
            }
            Token::Str(s) => Err(format!("texto \"{s}\" fuera de mask(...) en la posición {at}")),
            t => Err(format!("falta un valor en la posición {at} ({})", describe(&t))),
        }
    }
}

fn match_sym(s: &str) -> &'static str {
    ["+", "-", "*", "/", "^", "(", ")", ",", ".", "<", ">", "<=", ">=", "==", "!="]
        .into_iter()
        .find(|x| *x == s)
        .unwrap_or("")
}

fn describe(t: &Token) -> String {
    match t {
        Token::Num(x) => format!("hay el número {x}"),
        Token::Ident(s) => format!("hay '{s}'"),
        Token::Str(s) => format!("hay el texto \"{s}\""),
        Token::Sym(s) => format!("hay '{s}'"),
        Token::End => "se acaba".into(),
    }
}

fn parse(src: &str) -> Result<Expr, String> {
    if src.trim().is_empty() {
        return Err("el campo está vacío".into());
    }
    let mut p = Parser { toks: tokens(src)?, i: 0 };
    let e = p.comparison()?;
    if *p.peek() != Token::End {
        return Err(format!("sobra lo de la posición {} ({})", p.at(), describe(p.peek())));
    }
    Ok(e)
}

// ---------- Tipos ----------

/// Variables que se pueden leer.
pub const VARIABLES: &[&str] = &["p", "n", "uv", "color", "rel", "bbox_min", "bbox_max", "pi"];

/// Funciones (nombre, argumentos).
pub const FUNCTIONS: &[(&str, &str)] = &[
    ("sin", "x"),
    ("cos", "x"),
    ("tan", "x"),
    ("asin", "x"),
    ("acos", "x"),
    ("atan", "x"),
    ("atan2", "y, x"),
    ("sqrt", "x"),
    ("abs", "x"),
    ("sign", "x"),
    ("floor", "x"),
    ("ceil", "x"),
    ("round", "x"),
    ("fract", "x"),
    ("exp", "x"),
    ("log", "x"),
    ("pow", "x, e"),
    ("mod", "x, m"),
    ("min", "a, b"),
    ("max", "a, b"),
    ("clamp", "x, lo, hi"),
    ("mix", "a, b, t"),
    ("step", "borde, x"),
    ("smoothstep", "a, b, x"),
    ("if", "condición, sí, no"),
    ("vec", "x, y, z"),
    ("length", "v"),
    ("distance", "a, b"),
    ("dot", "a, b"),
    ("cross", "a, b"),
    ("normalize", "v"),
    ("noise", "v"),
    ("fbm", "v, octavas"),
    ("voronoi", "v"),
    ("cell", "v"),
    ("random", "x"),
    ("mask", "\"nombre\""),
];

/// Funciones de un argumento que actúan en cada componente.
const UNARY: &[&str] = &[
    "sin", "cos", "tan", "asin", "acos", "atan", "sqrt", "abs", "sign", "floor", "ceil", "round", "fract", "exp", "log",
];

/// Funciones de varios argumentos que actúan en cada componente (un número
/// vale para los tres ejes).
const COMPONENTWISE: &[(&str, usize)] =
    &[("atan2", 2), ("pow", 2), ("mod", 2), ("min", 2), ("max", 2), ("step", 2), ("clamp", 3), ("mix", 3), ("smoothstep", 3)];

fn wider(a: Kind, b: Kind) -> Kind {
    if a == Kind::Vector || b == Kind::Vector {
        Kind::Vector
    } else {
        Kind::Number
    }
}

fn kind_of(e: &Expr, mask: &dyn Fn(&str) -> Option<usize>) -> Result<Kind, String> {
    Ok(match e {
        Expr::Num(_) => Kind::Number,
        Expr::Var(name, at) => match name.as_str() {
            "p" | "n" | "uv" | "color" | "rel" | "bbox_min" | "bbox_max" => Kind::Vector,
            "pi" => Kind::Number,
            other => {
                let hint = if FUNCTIONS.iter().any(|(f, _)| *f == other) { format!(" ({other} es una función: {other}(...))") } else { String::new() };
                return Err(format!("no existe la variable '{other}' (posición {at}){hint}; hay {}", VARIABLES.join(", ")));
            }
        },
        Expr::Mask(name, at) => {
            if mask(name).is_none() {
                return Err(format!("no existe la máscara '{name}' (posición {at}); créala antes con la op mask"));
            }
            Kind::Number
        }
        Expr::Neg(x) => kind_of(x, mask)?,
        Expr::Component(x, _, at) => {
            if kind_of(x, mask)? != Kind::Vector {
                return Err(format!("'.' en la posición {at} pide un vector y hay un número"));
            }
            Kind::Number
        }
        Expr::Bin(op, a, b, at) => {
            let (ka, kb) = (kind_of(a, mask)?, kind_of(b, mask)?);
            match op {
                Bin::Add | Bin::Sub | Bin::Mul | Bin::Div | Bin::Pow => wider(ka, kb),
                _ => {
                    if ka != Kind::Number || kb != Kind::Number {
                        return Err(format!(
                            "la comparación de la posición {at} es entre números (de un vector, usa .x, length(...)…)"
                        ));
                    }
                    Kind::Number
                }
            }
        }
        Expr::Call(name, args, at) => {
            let kinds = args.iter().map(|a| kind_of(a, mask)).collect::<Result<Vec<_>, _>>()?;
            let arity = |range: std::ops::RangeInclusive<usize>| -> Result<(), String> {
                if range.contains(&kinds.len()) {
                    Ok(())
                } else {
                    let want = FUNCTIONS.iter().find(|(f, _)| f == name).map_or("", |(_, a)| a);
                    Err(format!("{name}({want}) en la posición {at} lleva {} y tiene {}", plural(*range.start(), *range.end()), kinds.len()))
                }
            };
            let vector = |i: usize| -> Result<(), String> {
                if kinds[i] == Kind::Vector {
                    Ok(())
                } else {
                    Err(format!("{name} (posición {at}) pide un vector en el argumento {} (vec(x, y, z) o p)", i + 1))
                }
            };
            let number = |i: usize| -> Result<(), String> {
                if kinds[i] == Kind::Number {
                    Ok(())
                } else {
                    Err(format!("{name} (posición {at}) pide un número en el argumento {}", i + 1))
                }
            };
            match name.as_str() {
                n if UNARY.contains(&n) => {
                    arity(1..=1)?;
                    kinds[0]
                }
                n if COMPONENTWISE.iter().any(|(f, _)| *f == n) => {
                    let k = COMPONENTWISE.iter().find(|(f, _)| *f == n).unwrap().1;
                    arity(k..=k)?;
                    kinds.iter().copied().fold(Kind::Number, wider)
                }
                "if" => {
                    arity(3..=3)?;
                    number(0)?;
                    wider(kinds[1], kinds[2])
                }
                "vec" => {
                    if kinds.len() != 1 {
                        arity(3..=3)?;
                    }
                    for i in 0..kinds.len() {
                        number(i)?;
                    }
                    Kind::Vector
                }
                "length" | "normalize" => {
                    arity(1..=1)?;
                    vector(0)?;
                    if name == "length" {
                        Kind::Number
                    } else {
                        Kind::Vector
                    }
                }
                "distance" | "dot" | "cross" => {
                    arity(2..=2)?;
                    vector(0)?;
                    vector(1)?;
                    if name == "cross" {
                        Kind::Vector
                    } else {
                        Kind::Number
                    }
                }
                "noise" | "voronoi" | "cell" => {
                    arity(1..=1)?;
                    vector(0)?;
                    Kind::Number
                }
                "fbm" => {
                    arity(1..=2)?;
                    vector(0)?;
                    if kinds.len() == 2 {
                        number(1)?;
                    }
                    Kind::Number
                }
                "random" => {
                    arity(1..=1)?;
                    Kind::Number
                }
                other => {
                    let names: Vec<&str> = FUNCTIONS.iter().map(|(f, _)| *f).collect();
                    return Err(format!("no existe la función '{other}' (posición {at}); hay {}", names.join(", ")));
                }
            }
        }
    })
}

fn plural(lo: usize, hi: usize) -> String {
    let n = |k: usize| if k == 1 { "1 argumento".to_string() } else { format!("{k} argumentos") };
    if lo == hi {
        n(lo)
    } else {
        format!("de {lo} a {}", n(hi))
    }
}

// ---------- Árbol (nodos) ----------

/// El campo como árbol de nodos, para editarlo como grafo: cada nodo es un
/// número, una variable, una máscara, una operación o una función, y sus
/// entradas son sus hijos. `Tree::parse` lo lee del texto y `to_source` lo
/// vuelve a escribir (el texto sigue siendo lo que se guarda).
#[derive(Clone, Debug, PartialEq)]
pub enum Tree {
    Number(f64),
    Var(String),
    Mask(String),
    Neg(Box<Tree>),
    /// Operación entre dos: uno de `OPERATORS`.
    Op(String, Box<Tree>, Box<Tree>),
    Call(String, Vec<Tree>),
    /// Componente de un vector (0 = x, 1 = y, 2 = z).
    Component(Box<Tree>, usize),
}

/// Operaciones entre dos valores, como se escriben.
pub const OPERATORS: &[&str] = &["+", "-", "*", "/", "^", "<", ">", "<=", ">=", "==", "!="];

fn bin_symbol(b: Bin) -> &'static str {
    match b {
        Bin::Add => "+",
        Bin::Sub => "-",
        Bin::Mul => "*",
        Bin::Div => "/",
        Bin::Pow => "^",
        Bin::Lt => "<",
        Bin::Gt => ">",
        Bin::Le => "<=",
        Bin::Ge => ">=",
        Bin::Eq => "==",
        Bin::Ne => "!=",
    }
}

fn bin_of(s: &str) -> Option<Bin> {
    [Bin::Add, Bin::Sub, Bin::Mul, Bin::Div, Bin::Pow, Bin::Lt, Bin::Gt, Bin::Le, Bin::Ge, Bin::Eq, Bin::Ne]
        .into_iter()
        .find(|b| bin_symbol(*b) == s)
}

/// Precedencia al escribir: comparación 1, suma 2, producto 3, signo 4,
/// potencia 5, componente 6 y valores sueltos 7.
fn precedence(op: &str) -> u8 {
    match op {
        "+" | "-" => 2,
        "*" | "/" => 3,
        "^" => 5,
        _ => 1,
    }
}

impl Tree {
    pub fn parse(src: &str) -> Result<Tree, String> {
        Ok(Tree::from_expr(parse(src)?))
    }

    fn from_expr(e: Expr) -> Tree {
        match e {
            Expr::Num(x) => Tree::Number(x),
            Expr::Var(v, _) => Tree::Var(v),
            Expr::Mask(m, _) => Tree::Mask(m),
            // Un número con signo es un número (va dentro de la entrada que lo usa).
            Expr::Neg(x) => match Tree::from_expr(*x) {
                Tree::Number(v) => Tree::Number(-v),
                t => Tree::Neg(Box::new(t)),
            },
            Expr::Bin(b, x, y, _) => {
                Tree::Op(bin_symbol(b).to_string(), Box::new(Tree::from_expr(*x)), Box::new(Tree::from_expr(*y)))
            }
            Expr::Call(f, args, _) => Tree::Call(f, args.into_iter().map(Tree::from_expr).collect()),
            Expr::Component(x, axis, _) => Tree::Component(Box::new(Tree::from_expr(*x)), axis),
        }
    }

    fn to_expr(&self) -> Result<Expr, String> {
        Ok(match self {
            Tree::Number(x) => Expr::Num(*x),
            Tree::Var(v) => Expr::Var(v.clone(), 0),
            Tree::Mask(m) => Expr::Mask(m.clone(), 0),
            Tree::Neg(x) => Expr::Neg(Box::new(x.to_expr()?)),
            Tree::Op(op, a, b) => {
                let bin = bin_of(op).ok_or_else(|| format!("no existe la operación '{op}'"))?;
                Expr::Bin(bin, Box::new(a.to_expr()?), Box::new(b.to_expr()?), 0)
            }
            Tree::Call(f, args) => Expr::Call(f.clone(), args.iter().map(Tree::to_expr).collect::<Result<_, _>>()?, 0),
            Tree::Component(x, axis) => Expr::Component(Box::new(x.to_expr()?), *axis, 0),
        })
    }

    /// Tipo del resultado; `masks` son las que existen (None: cualquiera).
    /// Los errores no dicen posición (no hay texto).
    pub fn kind(&self, masks: Option<&[String]>) -> Result<Kind, String> {
        let lookup = |name: &str| match masks {
            Some(m) => m.iter().position(|x| x == name),
            None => Some(0),
        };
        kind_of(&self.to_expr()?, &lookup)
            .map_err(|e| [" en la posición 0", " de la posición 0", " (posición 0)"].iter().fold(e, |e, s| e.replace(s, "")))
    }

    /// Las entradas del nodo.
    pub fn children(&self) -> Vec<&Tree> {
        match self {
            Tree::Number(_) | Tree::Var(_) | Tree::Mask(_) => Vec::new(),
            Tree::Neg(x) | Tree::Component(x, _) => vec![x],
            Tree::Op(_, a, b) => vec![a, b],
            Tree::Call(_, args) => args.iter().collect(),
        }
    }

    pub fn children_mut(&mut self) -> Vec<&mut Tree> {
        match self {
            Tree::Number(_) | Tree::Var(_) | Tree::Mask(_) => Vec::new(),
            Tree::Neg(x) | Tree::Component(x, _) => vec![x],
            Tree::Op(_, a, b) => vec![a, b],
            Tree::Call(_, args) => args.iter_mut().collect(),
        }
    }

    /// El nodo al que lleva `path` (índices de entrada desde la raíz).
    pub fn at(&self, path: &[usize]) -> Option<&Tree> {
        match path.split_first() {
            None => Some(self),
            Some((i, rest)) => self.children().get(*i)?.at(rest),
        }
    }

    pub fn at_mut(&mut self, path: &[usize]) -> Option<&mut Tree> {
        match path.split_first() {
            None => Some(self),
            Some((i, rest)) => self.children_mut().into_iter().nth(*i)?.at_mut(rest),
        }
    }

    /// Nombres de las entradas (los argumentos de una función).
    pub fn input_names(&self) -> Vec<String> {
        match self {
            Tree::Neg(_) | Tree::Component(..) => vec!["v".into()],
            Tree::Op(..) => vec!["a".into(), "b".into()],
            Tree::Call(f, args) => {
                let names: Vec<&str> =
                    FUNCTIONS.iter().find(|(n, _)| n == f).map_or(Vec::new(), |(_, a)| a.split(", ").collect());
                (0..args.len()).map(|i| names.get(i).map_or(format!("{}", i + 1), |s| s.to_string())).collect()
            }
            _ => Vec::new(),
        }
    }

    /// La función `name` con entradas de partida que ya tienen sentido
    /// (`p` donde pide un vector).
    pub fn call_template(name: &str) -> Tree {
        let n = Tree::Number;
        let p = || Tree::Var("p".into());
        let args = match name {
            "atan2" => vec![n(1.0), n(1.0)],
            "pow" => vec![n(1.0), n(2.0)],
            "mod" => vec![n(1.0), n(1.0)],
            "min" | "max" => vec![n(0.0), n(1.0)],
            "clamp" => vec![n(0.5), n(0.0), n(1.0)],
            "mix" => vec![n(0.0), n(1.0), n(0.5)],
            "step" => vec![n(0.5), n(0.0)],
            "smoothstep" => vec![n(0.0), n(1.0), n(0.5)],
            "if" => vec![Tree::Op(">".into(), Box::new(Tree::Component(Box::new(Tree::Var("n".into())), 1)), Box::new(n(0.5))), n(1.0), n(0.0)],
            "vec" => vec![n(0.0), n(0.0), n(0.0)],
            "length" | "normalize" | "noise" | "voronoi" | "cell" | "random" => vec![p()],
            "distance" | "dot" | "cross" => vec![p(), Tree::Call("vec".into(), vec![n(0.0), n(1.0), n(0.0)])],
            "fbm" => vec![p(), n(4.0)],
            "mask" => return Tree::Mask(String::new()),
            _ => vec![n(0.0)],
        };
        Tree::Call(name.to_string(), args)
    }

    /// El texto del campo, con los paréntesis justos.
    pub fn to_source(&self) -> String {
        self.write().0
    }

    /// Texto y su precedencia.
    fn write(&self) -> (String, u8) {
        let wrap = |t: &Tree, min: u8| {
            let (s, p) = t.write();
            if p < min {
                format!("({s})")
            } else {
                s
            }
        };
        match self {
            Tree::Number(x) => {
                let s = if *x == 0.0 { "0".to_string() } else { format!("{x}") };
                let p = if s.starts_with('-') { 4 } else { 7 };
                (s, p)
            }
            Tree::Var(v) => (v.clone(), 7),
            Tree::Mask(m) => {
                let q = if m.contains('"') { '\'' } else { '"' };
                (format!("mask({q}{m}{q})"), 7)
            }
            Tree::Neg(x) => (format!("-{}", wrap(x, 4)), 4),
            Tree::Component(x, axis) => (format!("{}.{}", wrap(x, 6), ["x", "y", "z"][(*axis).min(2)]), 6),
            Tree::Call(f, args) => (format!("{f}({})", args.iter().map(Tree::to_source).collect::<Vec<_>>().join(", ")), 7),
            Tree::Op(op, a, b) => {
                let prec = precedence(op);
                let (left, right) = match prec {
                    // La potencia agrupa a la derecha: su base es un componente y el exponente, un signo.
                    5 => (wrap(a, 6), wrap(b, 4)),
                    // Las comparaciones no se encadenan.
                    1 => (wrap(a, 2), wrap(b, 2)),
                    _ => (wrap(a, prec), wrap(b, prec + 1)),
                };
                let s = if prec == 5 { format!("{left}^{right}") } else { format!("{left} {op} {right}") };
                (s, prec)
            }
        }
    }
}

// ---------- Evaluación ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    P,
    N,
    Uv,
    Color,
    Rel,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fun {
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sqrt,
    Abs,
    Sign,
    Floor,
    Ceil,
    Round,
    Fract,
    Exp,
    Log,
    Atan2,
    Pow,
    Mod,
    Min,
    Max,
    Step,
    Clamp,
    Mix,
    Smoothstep,
    Vec,
    Length,
    Distance,
    Dot,
    Cross,
    Normalize,
    Noise,
    Fbm,
    Voronoi,
    Cell,
    Random,
}

/// Árbol compilado: las variables, resueltas; las constantes, plegadas.
#[derive(Clone, Debug)]
enum Node {
    Const(Value),
    Input(Input, DVec3, DVec3),
    Mask(usize),
    Neg(Box<Node>),
    Bin(Bin, Box<Node>, Box<Node>),
    Call(Fun, Vec<Node>),
    /// Condición, sí, no y si el resultado es un vector.
    If(Box<Node>, Box<Node>, Box<Node>, bool),
    Component(Box<Node>, usize),
}

fn fun(name: &str) -> Fun {
    match name {
        "sin" => Fun::Sin,
        "cos" => Fun::Cos,
        "tan" => Fun::Tan,
        "asin" => Fun::Asin,
        "acos" => Fun::Acos,
        "atan" => Fun::Atan,
        "sqrt" => Fun::Sqrt,
        "abs" => Fun::Abs,
        "sign" => Fun::Sign,
        "floor" => Fun::Floor,
        "ceil" => Fun::Ceil,
        "round" => Fun::Round,
        "fract" => Fun::Fract,
        "exp" => Fun::Exp,
        "log" => Fun::Log,
        "atan2" => Fun::Atan2,
        "pow" => Fun::Pow,
        "mod" => Fun::Mod,
        "min" => Fun::Min,
        "max" => Fun::Max,
        "step" => Fun::Step,
        "clamp" => Fun::Clamp,
        "mix" => Fun::Mix,
        "smoothstep" => Fun::Smoothstep,
        "vec" => Fun::Vec,
        "length" => Fun::Length,
        "distance" => Fun::Distance,
        "dot" => Fun::Dot,
        "cross" => Fun::Cross,
        "normalize" => Fun::Normalize,
        "noise" => Fun::Noise,
        "fbm" => Fun::Fbm,
        "voronoi" => Fun::Voronoi,
        "cell" => Fun::Cell,
        _ => Fun::Random,
    }
}

/// Pasa el árbol comprobado a `Node` (ya no puede fallar).
fn lower(e: Expr, env: &Env, reads: &mut Reads) -> Node {
    let (lo, hi) = env.bbox;
    let node = match e {
        Expr::Num(x) => Node::Const(Value::Number(x)),
        Expr::Var(name, _) => match name.as_str() {
            "pi" => Node::Const(Value::Number(std::f64::consts::PI)),
            "bbox_min" => Node::Const(Value::Vector(lo)),
            "bbox_max" => Node::Const(Value::Vector(hi)),
            "p" => Node::Input(Input::P, lo, hi),
            "rel" => Node::Input(Input::Rel, lo, hi),
            "n" => {
                reads.normal = true;
                Node::Input(Input::N, lo, hi)
            }
            "uv" => {
                reads.uv = true;
                Node::Input(Input::Uv, lo, hi)
            }
            _ => {
                reads.color = true;
                Node::Input(Input::Color, lo, hi)
            }
        },
        Expr::Mask(name, _) => {
            reads.mask = true;
            Node::Mask(env.masks.iter().position(|m| *m == name).unwrap_or(0))
        }
        Expr::Neg(x) => Node::Neg(Box::new(lower(*x, env, reads))),
        Expr::Bin(op, a, b, _) => Node::Bin(op, Box::new(lower(*a, env, reads)), Box::new(lower(*b, env, reads))),
        Expr::Call(name, args, _) => {
            let mut args: Vec<Node> = args.into_iter().map(|a| lower(a, env, reads)).collect();
            if name == "if" {
                let no = args.pop().expect("3 argumentos");
                let yes = args.pop().expect("3 argumentos");
                let vector = wider(kind(&yes), kind(&no)) == Kind::Vector;
                Node::If(Box::new(args.pop().expect("3 argumentos")), Box::new(yes), Box::new(no), vector)
            } else {
                Node::Call(fun(&name), args)
            }
        }
        Expr::Component(x, axis, _) => Node::Component(Box::new(lower(*x, env, reads)), axis),
    };
    fold(node)
}

/// Calcula ya lo que no depende del punto.
fn fold(node: Node) -> Node {
    let constant = match &node {
        Node::Neg(x) | Node::Component(x, _) => matches!(**x, Node::Const(_)),
        Node::Bin(_, a, b) => matches!(**a, Node::Const(_)) && matches!(**b, Node::Const(_)),
        Node::Call(_, args) => args.iter().all(|a| matches!(a, Node::Const(_))),
        Node::If(c, yes, no, _) => [c, yes, no].iter().all(|a| matches!(***a, Node::Const(_))),
        _ => false,
    };
    if constant {
        Node::Const(eval(&node, &Inputs::default()))
    } else {
        node
    }
}

fn map1(x: Value, f: impl Fn(f64) -> f64) -> Value {
    match x {
        Value::Number(a) => Value::Number(f(a)),
        Value::Vector(v) => Value::Vector(DVec3::new(f(v.x), f(v.y), f(v.z))),
    }
}

fn map_n(args: &[Value], f: impl Fn(&[f64]) -> f64) -> Value {
    if args.iter().all(|a| matches!(a, Value::Number(_))) {
        let xs: Vec<f64> = args.iter().map(|a| a.number()).collect();
        return Value::Number(f(&xs));
    }
    let vs: Vec<DVec3> = args.iter().map(|a| a.vector()).collect();
    let axis = |k: usize| f(&vs.iter().map(|v| v[k]).collect::<Vec<_>>());
    Value::Vector(DVec3::new(axis(0), axis(1), axis(2)))
}

fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    if a == b {
        return if x < a { 0.0 } else { 1.0 };
    }
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn eval(node: &Node, at: &Inputs) -> Value {
    match node {
        Node::Const(v) => *v,
        Node::Input(input, lo, hi) => Value::Vector(match input {
            Input::P => at.p,
            Input::N => at.n,
            Input::Uv => at.uv,
            Input::Color => at.color,
            Input::Rel => (at.p - *lo) / (*hi - *lo).max(DVec3::splat(1e-12)),
        }),
        Node::Mask(k) => Value::Number(at.mask[*k]),
        Node::Neg(x) => map1(eval(x, at), |a| -a),
        Node::Component(x, k) => Value::Number(eval(x, at).vector()[*k]),
        Node::Bin(op, a, b) => {
            let (a, b) = (eval(a, at), eval(b, at));
            let bool = |c: bool| Value::Number(if c { 1.0 } else { 0.0 });
            match op {
                Bin::Add => map_n(&[a, b], |x| x[0] + x[1]),
                Bin::Sub => map_n(&[a, b], |x| x[0] - x[1]),
                Bin::Mul => map_n(&[a, b], |x| x[0] * x[1]),
                Bin::Div => map_n(&[a, b], |x| x[0] / x[1]),
                Bin::Pow => map_n(&[a, b], |x| x[0].powf(x[1])),
                Bin::Lt => bool(a.number() < b.number()),
                Bin::Gt => bool(a.number() > b.number()),
                Bin::Le => bool(a.number() <= b.number()),
                Bin::Ge => bool(a.number() >= b.number()),
                Bin::Eq => bool(a.number() == b.number()),
                Bin::Ne => bool(a.number() != b.number()),
            }
        }
        // Solo se evalúa la rama que toca.
        Node::If(c, yes, no, vector) => {
            let v = eval(if eval(c, at).number() > 0.5 { yes } else { no }, at);
            if *vector {
                Value::Vector(v.vector())
            } else {
                v
            }
        }
        Node::Call(f, args) => {
            let v: Vec<Value> = args.iter().map(|a| eval(a, at)).collect();
            call(*f, &v)
        }
    }
}

/// Tipo de un nodo compilado (para que `if` dé siempre el mismo).
fn kind(node: &Node) -> Kind {
    match node {
        Node::Const(Value::Number(_)) | Node::Mask(_) | Node::Component(..) => Kind::Number,
        Node::Const(Value::Vector(_)) | Node::Input(..) => Kind::Vector,
        Node::Neg(x) => kind(x),
        Node::If(_, _, _, vector) => if *vector { Kind::Vector } else { Kind::Number },
        Node::Bin(op, a, b) => match op {
            Bin::Add | Bin::Sub | Bin::Mul | Bin::Div | Bin::Pow => wider(kind(a), kind(b)),
            _ => Kind::Number,
        },
        Node::Call(f, args) => match f {
            Fun::Vec | Fun::Cross | Fun::Normalize => Kind::Vector,
            Fun::Length | Fun::Distance | Fun::Dot | Fun::Noise | Fun::Fbm | Fun::Voronoi | Fun::Cell | Fun::Random => {
                Kind::Number
            }
            _ => args.iter().map(kind).fold(Kind::Number, wider),
        },
    }
}

fn call(f: Fun, v: &[Value]) -> Value {
    use Fun::*;
    match f {
        Sin => map1(v[0], f64::sin),
        Cos => map1(v[0], f64::cos),
        Tan => map1(v[0], f64::tan),
        Asin => map1(v[0], |x| x.clamp(-1.0, 1.0).asin()),
        Acos => map1(v[0], |x| x.clamp(-1.0, 1.0).acos()),
        Atan => map1(v[0], f64::atan),
        Sqrt => map1(v[0], |x| x.max(0.0).sqrt()),
        Abs => map1(v[0], f64::abs),
        Sign => map1(v[0], |x| if x > 0.0 { 1.0 } else if x < 0.0 { -1.0 } else { 0.0 }),
        Floor => map1(v[0], f64::floor),
        Ceil => map1(v[0], f64::ceil),
        Round => map1(v[0], f64::round),
        Fract => map1(v[0], |x| x - x.floor()),
        Exp => map1(v[0], f64::exp),
        Log => map1(v[0], |x| if x > 0.0 { x.ln() } else { 0.0 }),
        Atan2 => map_n(v, |x| x[0].atan2(x[1])),
        Pow => map_n(v, |x| x[0].powf(x[1])),
        Mod => map_n(v, |x| if x[1] == 0.0 { 0.0 } else { x[0] - x[1] * (x[0] / x[1]).floor() }),
        Min => map_n(v, |x| x[0].min(x[1])),
        Max => map_n(v, |x| x[0].max(x[1])),
        Step => map_n(v, |x| if x[1] < x[0] { 0.0 } else { 1.0 }),
        Clamp => map_n(v, |x| x[0].max(x[1]).min(x[2])),
        Mix => map_n(v, |x| x[0] + (x[1] - x[0]) * x[2]),
        Smoothstep => map_n(v, |x| smoothstep(x[0], x[1], x[2])),
        Vec => match v {
            [x] => Value::Vector(DVec3::splat(x.number())),
            _ => Value::Vector(DVec3::new(v[0].number(), v[1].number(), v[2].number())),
        },
        Length => Value::Number(v[0].vector().length()),
        Distance => Value::Number(v[0].vector().distance(v[1].vector())),
        Dot => Value::Number(v[0].vector().dot(v[1].vector())),
        Cross => Value::Vector(v[0].vector().cross(v[1].vector())),
        Normalize => Value::Vector(v[0].vector().normalize_or_zero()),
        Noise => Value::Number(noise(v[0].vector())),
        Fbm => {
            let octaves = v.get(1).map_or(5.0, |o| o.number()).round().clamp(1.0, 12.0) as u32;
            Value::Number(fbm(v[0].vector(), octaves))
        }
        Voronoi => Value::Number(voronoi(v[0].vector()).0),
        Cell => Value::Number(voronoi(v[0].vector()).1),
        Random => Value::Number(match v[0] {
            Value::Number(x) => hash_f64(&[x]),
            Value::Vector(p) => hash_f64(&[p.x, p.y, p.z]),
        }),
    }
}

// ---------- Ruido ----------

fn mix64(mut h: u64) -> u64 {
    h ^= h >> 33;
    h = h.wrapping_mul(0xff51_afd7_ed55_8ccd);
    h ^= h >> 33;
    h = h.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    h ^ (h >> 33)
}

fn hash_ints(c: [i64; 3]) -> u64 {
    let mut h = 0x9E37_79B9_7F4A_7C15u64;
    for x in c {
        h = mix64(h ^ x as u64);
    }
    h
}

/// Número en [0, 1) a partir de valores (redondeados al micrómetro, para
/// que el mismo punto dé lo mismo aunque llegue por caminos distintos).
fn hash_f64(xs: &[f64]) -> f64 {
    let mut h = 0x2545_F491_4F6C_DD1Du64;
    for x in xs {
        h = mix64(h ^ ((x * 1e6).round() as i64) as u64);
    }
    (h >> 11) as f64 / (1u64 << 53) as f64
}

fn unit(h: u64) -> f64 {
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// Gradiente de la esquina (uno de los 12 de Perlin).
fn gradient(c: [i64; 3]) -> DVec3 {
    const G: [[f64; 3]; 12] = [
        [1.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0],
        [1.0, -1.0, 0.0],
        [-1.0, -1.0, 0.0],
        [1.0, 0.0, 1.0],
        [-1.0, 0.0, 1.0],
        [1.0, 0.0, -1.0],
        [-1.0, 0.0, -1.0],
        [0.0, 1.0, 1.0],
        [0.0, -1.0, 1.0],
        [0.0, 1.0, -1.0],
        [0.0, -1.0, -1.0],
    ];
    DVec3::from(G[(hash_ints(c) % 12) as usize])
}

/// Ruido de gradiente (Perlin) de periodo 1, entre -1 y 1 aproximadamente.
pub fn noise(p: DVec3) -> f64 {
    let base = p.floor();
    let f = p - base;
    let c = [base.x as i64, base.y as i64, base.z as i64];
    let fade = |t: f64| t * t * t * (t * (t * 6.0 - 15.0) + 10.0);
    let (u, v, w) = (fade(f.x), fade(f.y), fade(f.z));
    let corner = |dx: i64, dy: i64, dz: i64| {
        let g = gradient([c[0] + dx, c[1] + dy, c[2] + dz]);
        g.dot(f - DVec3::new(dx as f64, dy as f64, dz as f64))
    };
    let lerp = |a: f64, b: f64, t: f64| a + (b - a) * t;
    let x00 = lerp(corner(0, 0, 0), corner(1, 0, 0), u);
    let x10 = lerp(corner(0, 1, 0), corner(1, 1, 0), u);
    let x01 = lerp(corner(0, 0, 1), corner(1, 0, 1), u);
    let x11 = lerp(corner(0, 1, 1), corner(1, 1, 1), u);
    lerp(lerp(x00, x10, v), lerp(x01, x11, v), w).clamp(-1.0, 1.0)
}

/// Suma de octavas de `noise` (cada una al doble de frecuencia y la mitad de
/// amplitud), normalizada a -1..1 aproximadamente.
pub fn fbm(p: DVec3, octaves: u32) -> f64 {
    let (mut sum, mut amp, mut norm, mut q) = (0.0, 1.0, 0.0, p);
    for k in 0..octaves {
        // Cada octava, desplazada para que no coincidan los ceros de la red.
        sum += noise(q + DVec3::splat(k as f64 * 17.13)) * amp;
        norm += amp;
        amp *= 0.5;
        q *= 2.0;
    }
    sum / norm
}

/// Celdas de Voronoi de tamaño 1: distancia al punto de celda más cercano
/// (0 en él; ~0.5 en los bordes) y un número en [0, 1) de esa celda.
pub fn voronoi(p: DVec3) -> (f64, f64) {
    let base = p.floor();
    let c = [base.x as i64, base.y as i64, base.z as i64];
    let mut best = (f64::INFINITY, 0.0);
    for dx in -1..=1 {
        for dy in -1..=1 {
            for dz in -1..=1 {
                let cell = [c[0] + dx, c[1] + dy, c[2] + dz];
                let h = hash_ints(cell);
                let jitter = DVec3::new(unit(h), unit(mix64(h ^ 1)), unit(mix64(h ^ 2)));
                let point = DVec3::new(cell[0] as f64, cell[1] as f64, cell[2] as f64) + jitter;
                let d = p.distance(point);
                if d < best.0 {
                    best = (d, unit(mix64(h ^ 3)));
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(src: &str, at: &Inputs) -> Value {
        let env = Env { masks: vec!["musgo".into()], bbox: (DVec3::ZERO, DVec3::new(2.0, 4.0, 2.0)) };
        Field::new(src).compile(&env).unwrap_or_else(|e| panic!("{src}: {e}")).eval(at)
    }

    #[test]
    fn arithmetic_and_precedence() {
        let at = Inputs::default();
        assert_eq!(run("1 + 2 * 3", &at), Value::Number(7.0));
        assert_eq!(run("-2^2", &at), Value::Number(-4.0));
        assert_eq!(run("2^-1", &at), Value::Number(0.5));
        assert_eq!(run("(1 + 2) * 3", &at), Value::Number(9.0));
        assert_eq!(run("1 < 2", &at), Value::Number(1.0));
        assert_eq!(run("if(0.2 > 0.5, 1, 2)", &at), Value::Number(2.0));
        assert_eq!(run("mix(0, 10, 0.25)", &at), Value::Number(2.5));
        assert_eq!(run("vec(1, 2, 3) * 2", &at), Value::Vector(DVec3::new(2.0, 4.0, 6.0)));
        assert_eq!(run("vec(1, 2, 3).y", &at), Value::Number(2.0));
        assert_eq!(run("1e-1 * 10", &at), Value::Number(1.0));
        assert_eq!(run("max(vec(1, 5, 0), 2)", &at), Value::Vector(DVec3::new(2.0, 5.0, 2.0)));
        assert_eq!(run("1 / 0", &at), Value::Number(0.0));
    }

    #[test]
    fn inputs_masks_and_box() {
        let at = Inputs { p: DVec3::new(1.0, 1.0, 0.0), n: DVec3::Y, mask: [0.7, 0.0, 0.0, 0.0], ..Inputs::default() };
        assert_eq!(run("p.x + n.y", &at), Value::Number(2.0));
        assert_eq!(run("mask(\"musgo\")", &at), Value::Number(0.7));
        assert_eq!(run("rel.y", &at), Value::Number(0.25));
        assert_eq!(run("bbox_max.y", &at), Value::Number(4.0));
        let env = Env { masks: vec!["musgo".into()], ..Env::default() };
        let prog = Field::new("n.y * mask('musgo') + p.x").compile(&env).unwrap();
        assert_eq!(prog.reads(), Reads { normal: true, mask: true, ..Reads::default() });
        assert_eq!(prog.kind(), Kind::Number);
    }

    #[test]
    fn errors_say_where_and_what() {
        let err = |src: &str| Field::new(src).compile(&Env::default()).unwrap_err();
        assert!(err("1 +").contains("falta un valor"), "{}", err("1 +"));
        assert!(err("q * 2").contains("no existe la variable 'q'"));
        assert!(err("noise(1)").contains("pide un vector"));
        assert!(err("p < 1").contains("entre números"));
        assert!(err("mask(\"pelo\")").contains("no existe la máscara 'pelo'"));
        assert!(err("ruido(p)").contains("no existe la función 'ruido'"));
        assert!(err("mix(1, 2)").contains("lleva 3 argumentos"));
        assert!(err("p.w").contains(".x, .y o .z"));
        assert!(err("1 2").contains("sobra"));
        assert!(err("").contains("vacío"));
        assert!(err("noise").contains("es una función"));
        assert_eq!(Field::new("noise(p)").check(), Ok(Kind::Number));
        assert_eq!(Field::new("mask('x') * n").check(), Ok(Kind::Vector));
    }

    #[test]
    fn trees_round_trip_with_the_right_parentheses() {
        for src in [
            "1 + 2 * 3",
            "(1 + 2) * 3",
            "1 - (2 - 3)",
            "1 - 2 - 3",
            "-2^2",
            "(-2)^2",
            "2^-1",
            "2^3^2",
            "(2^3)^2",
            "-p.x",
            "(p * 2).y",
            "1 < 2",
            "(1 < 2) < 3",
            "mix(0.2, 1, smoothstep(0.6, 0.9, n.y))",
            "0.05 * fbm(p * 4, 5) * mask('musgo')",
            "if(random(p) < 0.3, vec(1, 0, 0), -n)",
            "a / (b * c)",
            "1e-7 + 123456789",
            "mask(\"pelo\") - -1",
        ] {
            let t = Tree::parse(src).unwrap();
            let out = t.to_source();
            assert_eq!(Tree::parse(&out).unwrap(), t, "{src} → {out}");
        }
        assert_eq!(Tree::parse("(1 + 2) * 3").unwrap().to_source(), "(1 + 2) * 3");
        assert_eq!(Tree::parse("((p))").unwrap().to_source(), "p");
        // Un número negativo puesto a mano en una entrada se escribe con paréntesis donde hace falta.
        let t = Tree::Op("^".into(), Box::new(Tree::Number(-2.0)), Box::new(Tree::Number(2.0)));
        assert_eq!(t.to_source(), "(-2)^2");
        let t = Tree::Op("-".into(), Box::new(Tree::Number(1.0)), Box::new(Tree::Number(-2.0)));
        assert_eq!(t.to_source(), "1 - -2");
        assert_eq!(Tree::parse(&t.to_source()).unwrap(), t);
        assert_eq!(Tree::parse("-p").unwrap(), Tree::Neg(Box::new(Tree::Var("p".into()))));
        // Tipos por nodo, sin posiciones en los errores.
        let t = Tree::parse("noise(p) + n").unwrap();
        assert_eq!(t.kind(None), Ok(Kind::Vector));
        assert_eq!(t.at(&[0]).unwrap().kind(None), Ok(Kind::Number));
        let bad = Tree::parse("noise(1)").unwrap().kind(None).unwrap_err();
        assert!(bad.contains("pide un vector") && !bad.contains("posición"), "{bad}");
        assert!(Tree::parse("mask('x')").unwrap().kind(Some(&[])).unwrap_err().contains("'x'"));
        // Las funciones nuevas salen ya bien escritas.
        for (f, _) in FUNCTIONS {
            let t = Tree::call_template(f);
            if *f == "mask" {
                continue;
            }
            t.kind(None).unwrap_or_else(|e| panic!("{f}: {e}"));
            assert_eq!(t.input_names().len(), t.children().len(), "{f}");
        }
    }

    #[test]
    fn json_takes_text_or_number() {
        let f: Field = serde_json::from_str("0.25").unwrap();
        assert_eq!(f.source(), "0.25");
        let f: Field = serde_json::from_str("\"noise(p)\"").unwrap();
        assert_eq!(serde_json::to_string(&f).unwrap(), "\"noise(p)\"");
        assert!(serde_json::from_str::<Field>("[1]").is_err());
    }

    #[test]
    fn noise_is_smooth_bounded_and_repeatable() {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        let mut sum = 0.0;
        let count = 4000;
        for i in 0..count {
            let p = DVec3::new(i as f64 * 0.173, i as f64 * 0.071 + 3.0, i as f64 * 0.029 - 5.0);
            let x = noise(p);
            lo = lo.min(x);
            hi = hi.max(x);
            sum += x;
            // Continua: un paso pequeño cambia poco.
            assert!((noise(p + DVec3::splat(1e-4)) - x).abs() < 1e-3);
            assert_eq!(x, noise(p));
            let f = fbm(p, 5);
            assert!((-1.0..=1.0).contains(&f));
        }
        assert!(lo < -0.4 && hi > 0.4 && lo >= -1.0 && hi <= 1.0, "{lo}..{hi}");
        assert!((sum / count as f64).abs() < 0.1, "media {}", sum / count as f64);
        // En los nudos de la red vale 0.
        assert!(noise(DVec3::new(3.0, -2.0, 7.0)).abs() < 1e-12);
        let (d, c) = voronoi(DVec3::new(0.3, 0.6, 0.1));
        assert!((0.0..1.8).contains(&d) && (0.0..1.0).contains(&c));
        let r = run("random(p)", &Inputs { p: DVec3::new(0.5, 0.25, 1.0), ..Inputs::default() }).number();
        assert!((0.0..1.0).contains(&r));
    }
}
