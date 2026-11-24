//! Plugins: operaciones que no vienen con ModelEasy (op `plugin`).
//!
//! Un plugin es un manifiesto JSON, `<nombre>.json` o `<nombre>/plugin.json`,
//! en la carpeta `plugins` de la escena o en las del usuario
//! (`MODELEASY_PLUGINS`, `~/.config/modeleasy/plugins`). Declara sus
//! parámetros y hace una de dos cosas:
//!
//! - `ops`: una lista de ops con `$parámetros` (una macro). Solo combina lo
//!   que ya hay, así que vale desde cualquier carpeta.
//! - `command`: un programa en cualquier lenguaje que recibe por la entrada
//!   estándar los parámetros (y, con `reads_mesh`, la malla) en JSON y
//!   escribe la malla que añade (`add`) o la que sustituye a la de antes
//!   (`mesh`). Ejecuta código, así que solo se acepta desde las carpetas del
//!   usuario (no desde la de una escena que alguien te pasa).
//!
//! La caché de mallas (`eval::op_key`) lleva la versión de los archivos del
//! plugin: cambiarlo rehace las mallas que lo usan. Se espera que un programa
//! dé siempre lo mismo con la misma entrada.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use glam::{DVec2, DVec3};
use modeleasy_core::field::{Env, Inputs, Value};
use modeleasy_core::{Document, Field, Op, Selection};
use serde::Deserialize;
use serde_json::{json, Map, Value as Json};

use crate::eval::{self, Context};
use crate::import::Stamp;
use crate::mesh::{Face, Mesh};

/// Segundos que puede tardar un programa si su manifiesto no dice otra cosa.
const TIMEOUT: f64 = 30.0;
/// Plugins dentro de plugins, como mucho (corta los ciclos).
const MAX_DEPTH: usize = 8;

/// Una carpeta donde se buscan plugins.
#[derive(Clone, Debug, PartialEq)]
pub struct Folder {
    pub path: PathBuf,
    /// Del usuario: sus programas se pueden ejecutar.
    pub trusted: bool,
}

/// Carpetas de confianza añadidas por el programa (tests, opciones).
static EXTRA: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Añade una carpeta de plugins de confianza para todo el proceso.
pub fn trust(dir: impl Into<PathBuf>) {
    let dir = dir.into();
    let mut extra = EXTRA.lock().unwrap_or_else(|e| e.into_inner());
    if !extra.contains(&dir) {
        extra.push(dir);
    }
}

/// Las carpetas del usuario: `MODELEASY_PLUGINS` (varias, separadas como en
/// PATH), las añadidas con `trust` y `~/.config/modeleasy/plugins`.
pub fn user_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> =
        std::env::var_os("MODELEASY_PLUGINS").map(|v| std::env::split_paths(&v).collect()).unwrap_or_default();
    out.extend(EXTRA.lock().unwrap_or_else(|e| e.into_inner()).iter().cloned());
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    if let Some(c) = config {
        out.push(c.join("modeleasy").join("plugins"));
    }
    out.retain(|p| !p.as_os_str().is_empty());
    out.dedup();
    out
}

/// Dónde se buscan, en orden: la carpeta `plugins` de la escena (la actual
/// sin escena) y las del usuario.
pub fn folders(base_dir: Option<&Path>) -> Vec<Folder> {
    let users = user_folders();
    let scene = base_dir.map_or_else(|| PathBuf::from("plugins"), |d| d.join("plugins"));
    let same = |a: &Path, b: &Path| a == b || (a.canonicalize().ok().is_some_and(|x| Some(x) == b.canonicalize().ok()));
    let mut out = Vec::new();
    if !users.iter().any(|u| same(u, &scene)) {
        out.push(Folder { path: scene, trusted: false });
    }
    out.extend(users.into_iter().map(|path| Folder { path, trusted: true }));
    out
}

/// Un parámetro del manifiesto.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Param {
    /// Valor si la op no lo da (sin él, es obligatorio). Su tipo es el del
    /// parámetro (un entero pide enteros).
    #[serde(default)]
    pub default: Option<Json>,
    #[serde(default)]
    pub doc: String,
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(default)]
    description: String,
    #[serde(default)]
    params: BTreeMap<String, Param>,
    #[serde(default)]
    ops: Option<Vec<Json>>,
    #[serde(default)]
    command: Option<Vec<String>>,
    #[serde(default)]
    reads_mesh: bool,
    #[serde(default)]
    timeout: Option<f64>,
}

/// Lo que hace un plugin.
#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    /// Ops con `$parámetros`.
    Ops(Vec<Json>),
    /// Un programa: argumentos (el primero, relativo a la carpeta del plugin
    /// si existe ahí), si recibe la malla y cuánto puede tardar.
    Command { argv: Vec<String>, reads_mesh: bool, timeout: Duration },
}

/// Un plugin leído de su manifiesto.
#[derive(Clone, Debug, PartialEq)]
pub struct Plugin {
    pub name: String,
    pub manifest: PathBuf,
    /// Carpeta en la que corre el programa (la del manifiesto).
    pub dir: PathBuf,
    /// Es una carpeta propia (`<nombre>/plugin.json`): todos sus archivos son del plugin.
    pub own_folder: bool,
    pub trusted: bool,
    pub description: String,
    pub params: BTreeMap<String, Param>,
    pub kind: Kind,
}

fn is_ident(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && c.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn number_kind(v: &Json) -> &'static str {
    match v {
        Json::Null => "null",
        Json::Bool(_) => "un sí/no",
        Json::Number(n) if n.is_i64() || n.is_u64() => "un entero",
        Json::Number(_) => "un número",
        Json::String(_) => "un texto",
        Json::Array(_) => "una lista",
        Json::Object(_) => "un objeto",
    }
}

impl Plugin {
    /// Lee el manifiesto `path` del plugin `name`.
    pub fn load(name: &str, path: &Path, trusted: bool) -> Result<Plugin, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let m: Manifest = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        let kind = match (m.ops, m.command) {
            (Some(ops), None) => {
                if m.reads_mesh || m.timeout.is_some() {
                    return Err(format!("{}: reads_mesh y timeout son de los plugins con command", path.display()));
                }
                Kind::Ops(ops)
            }
            (None, Some(argv)) if !argv.is_empty() && !argv[0].is_empty() => {
                let t = m.timeout.unwrap_or(TIMEOUT);
                if !(t > 0.0 && t.is_finite()) {
                    return Err(format!("{}: timeout debe ser mayor que 0", path.display()));
                }
                Kind::Command { argv, reads_mesh: m.reads_mesh, timeout: Duration::from_secs_f64(t) }
            }
            (None, Some(_)) => return Err(format!("{}: command está vacío", path.display())),
            _ => return Err(format!("{}: el manifiesto necesita ops o command (uno de los dos)", path.display())),
        };
        for (k, p) in &m.params {
            if !is_ident(k) || k == "select" {
                return Err(format!("{}: el parámetro '{k}' necesita un nombre de letras, números y _ (y no select)", path.display()));
            }
            if let Some(d) = &p.default {
                check_range(k, p, d).map_err(|e| format!("{}: default de {e}", path.display()))?;
            }
        }
        let own_folder = path.file_name().is_some_and(|f| f == "plugin.json");
        Ok(Plugin {
            name: name.to_string(),
            manifest: path.to_path_buf(),
            dir: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            own_folder,
            trusted,
            description: m.description,
            params: m.params,
            kind,
        })
    }

    pub fn is_program(&self) -> bool {
        matches!(self.kind, Kind::Command { .. })
    }

    /// Los valores de todos los parámetros: los de la op, comprobados, y los
    /// que faltan por defecto.
    pub fn values(&self, given: &BTreeMap<String, Json>) -> Result<Map<String, Json>, String> {
        if let Some(k) = given.keys().find(|k| !self.params.contains_key(*k)) {
            return Err(format!("el plugin '{}' no tiene el parámetro '{k}'; {}", self.name, self.params_text()));
        }
        let mut out = Map::new();
        for (k, p) in &self.params {
            let v = match (given.get(k), &p.default) {
                (Some(v), Some(d)) => conform(k, v, d)?,
                (Some(v), None) => v.clone(),
                (None, Some(d)) => d.clone(),
                (None, None) => {
                    return Err(format!("falta el parámetro '{k}' del plugin '{}'; {}", self.name, self.params_text()))
                }
            };
            check_range(k, p, &v)?;
            out.insert(k.clone(), v);
        }
        Ok(out)
    }

    /// Los parámetros en una línea: `pasos=10 (peldaños, 1 a 100), alto=…`.
    pub fn params_text(&self) -> String {
        if self.params.is_empty() {
            return "sin parámetros".into();
        }
        let list: Vec<String> = self
            .params
            .iter()
            .map(|(k, p)| {
                let mut s = match &p.default {
                    Some(d) => format!("{k}={d}"),
                    None => format!("{k} (obligatorio)"),
                };
                let mut notes = Vec::new();
                if !p.doc.is_empty() {
                    notes.push(p.doc.clone());
                }
                match (p.min, p.max) {
                    (Some(a), Some(b)) => notes.push(format!("{a} a {b}")),
                    (Some(a), None) => notes.push(format!("≥ {a}")),
                    (None, Some(b)) => notes.push(format!("≤ {b}")),
                    _ => {}
                }
                if !notes.is_empty() {
                    s.push_str(&format!(" ({})", notes.join(", ")));
                }
                s
            })
            .collect();
        format!("parámetros: {}", list.join(", "))
    }

    /// Una línea para listarlo.
    pub fn summary(&self) -> String {
        let what = if self.is_program() { "programa" } else { "ops" };
        let desc = if self.description.is_empty() { String::new() } else { format!(" {}.", self.description.trim_end_matches('.')) };
        format!("{} ({what}):{desc} {}", self.name, self.params_text())
    }

    /// Los archivos que lo forman: el manifiesto y, en su carpeta propia,
    /// todo lo de dentro (sin ocultos ni `__pycache__`); si no, los archivos
    /// que nombra command.
    pub fn files(&self) -> Vec<PathBuf> {
        let mut out = vec![self.manifest.clone()];
        if self.own_folder {
            let mut stack = vec![(self.dir.clone(), 0)];
            while let Some((d, depth)) = stack.pop() {
                let Ok(rd) = std::fs::read_dir(&d) else { continue };
                for e in rd.flatten() {
                    let name = e.file_name();
                    let name = name.to_string_lossy();
                    if name.starts_with('.') || name == "__pycache__" || out.len() > 500 {
                        continue;
                    }
                    let p = e.path();
                    if p.is_dir() {
                        if depth < 4 {
                            stack.push((p, depth + 1));
                        }
                    } else if p != self.manifest {
                        out.push(p);
                    }
                }
            }
        } else if let Kind::Command { argv, .. } = &self.kind {
            out.extend(argv.iter().map(|a| self.dir.join(a)).filter(|p| p.is_file()));
        }
        out.sort();
        out.dedup();
        out
    }

    /// Versión de sus archivos.
    pub fn own_stamp(&self) -> Option<Stamp> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let mut newest = SystemTime::UNIX_EPOCH;
        for p in self.files() {
            let s = crate::import::stamp(&p)?;
            p.hash(&mut h);
            s.hash(&mut h);
            newest = newest.max(s.0);
        }
        self.trusted.hash(&mut h);
        Some((newest, h.finish()))
    }
}

/// Un valor de la op con el tipo del valor por defecto (un entero que llega
/// como 3.0 vale).
fn conform(k: &str, v: &Json, default: &Json) -> Result<Json, String> {
    let integer = |n: &serde_json::Number| n.is_i64() || n.is_u64();
    match (v, default) {
        (Json::Number(n), Json::Number(d)) if integer(d) && !integer(n) => {
            let x = n.as_f64().unwrap_or(f64::NAN);
            if x.fract() == 0.0 && x.abs() < 9e15 {
                Ok(json!(x as i64))
            } else {
                Err(format!("el parámetro '{k}' debe ser un entero (es {v})"))
            }
        }
        _ if std::mem::discriminant(v) == std::mem::discriminant(default) => Ok(v.clone()),
        _ => Err(format!("el parámetro '{k}' debe ser {} como su valor por defecto (es {})", number_kind(default), number_kind(v))),
    }
}

fn check_range(k: &str, p: &Param, v: &Json) -> Result<(), String> {
    let Some(x) = v.as_f64() else { return Ok(()) };
    if p.min.is_some_and(|m| x < m) || p.max.is_some_and(|m| x > m) {
        let lo = p.min.map_or("-∞".to_string(), |m| m.to_string());
        let hi = p.max.map_or("∞".to_string(), |m| m.to_string());
        return Err(format!("'{k}' = {x} fuera de [{lo}, {hi}]"));
    }
    Ok(())
}

fn valid_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err(format!("nombre de plugin inválido '{name}'"));
    }
    Ok(())
}

/// Busca el plugin `name` en `folders(base_dir)`.
pub fn find(base_dir: Option<&Path>, name: &str) -> Result<Plugin, String> {
    valid_name(name)?;
    let folders = folders(base_dir);
    for f in &folders {
        for path in [f.path.join(format!("{name}.json")), f.path.join(name).join("plugin.json")] {
            if path.is_file() {
                return Plugin::load(name, &path, f.trusted);
            }
        }
    }
    let names: Vec<String> = list(base_dir).into_iter().map(|(n, _)| n).collect();
    let where_: Vec<String> = folders.iter().map(|f| f.path.display().to_string()).collect();
    Err(format!(
        "no hay plugin '{name}' (se busca en {}); {}",
        where_.join(", "),
        if names.is_empty() { "no hay ninguno".to_string() } else { format!("hay: {}", names.join(", ")) }
    ))
}

/// Todos los plugins que se ven desde una escena, por nombre (el primero que
/// se encuentra tapa a los demás), con el error de los que no se pueden leer.
pub fn list(base_dir: Option<&Path>) -> Vec<(String, Result<Plugin, String>)> {
    let mut out: Vec<(String, Result<Plugin, String>)> = Vec::new();
    for f in folders(base_dir) {
        let Ok(rd) = std::fs::read_dir(&f.path) else { continue };
        let mut found: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if name.starts_with('.') {
                    return None;
                }
                if p.is_dir() {
                    let m = p.join("plugin.json");
                    m.is_file().then_some((name, m))
                } else {
                    let stem = name.strip_suffix(".json")?.to_string();
                    Some((stem, p))
                }
            })
            .collect();
        found.sort();
        for (name, path) in found {
            if !out.iter().any(|(n, _)| *n == name) {
                let p = Plugin::load(&name, &path, f.trusted);
                out.push((name, p));
            }
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

/// Los plugins de `list` en texto, uno por línea.
pub fn catalog_text(base_dir: Option<&Path>) -> String {
    let lines: Vec<String> = list(base_dir)
        .into_iter()
        .map(|(n, p)| match p {
            Ok(p) if p.is_program() && !p.trusted => {
                format!("{} (no se ejecuta: es un programa en la carpeta de la escena; cópialo a las del usuario)", p.summary())
            }
            Ok(p) => p.summary(),
            Err(e) => format!("{n}: error: {e}"),
        })
        .collect();
    if lines.is_empty() {
        let where_: Vec<String> = folders(base_dir).iter().map(|f| f.path.display().to_string()).collect();
        return format!("No hay plugins (se buscan en {}).", where_.join(", "));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Macros: sustitución de parámetros.

/// El texto de un valor dentro de otro texto (un campo o un nombre).
fn as_text(v: &Json) -> String {
    match v {
        Json::String(s) => s.clone(),
        Json::Bool(b) => if *b { "1" } else { "0" }.to_string(),
        Json::Array(a) if a.len() == 3 && a.iter().all(Json::is_number) => {
            let n: Vec<String> = a.iter().map(|x| x.to_string()).collect();
            format!("vec({})", n.join(", "))
        }
        other => other.to_string(),
    }
}

/// Un número de una expresión: entero si lo es (los campos enteros de las
/// ops no aceptan 3.0).
fn number_json(x: f64) -> Json {
    if x.fract() == 0.0 && x.abs() < 9e15 {
        json!(x as i64)
    } else {
        json!(x)
    }
}

/// Sustituye `$nombre` en un texto: entero, el valor tal cual (de cualquier
/// tipo); dentro de otro texto, su texto. Después, un texto que empieza por
/// `=` se calcula con el lenguaje de los campos (número o vector).
fn substitute_str(s: &str, vars: &Map<String, Json>) -> Result<Json, String> {
    if let Some(name) = s.strip_prefix('$').filter(|n| is_ident(n)) {
        return vars.get(name).cloned().ok_or_else(|| unknown(name, vars));
    }
    let mut text = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('$') {
        text.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        if let Some(r) = after.strip_prefix('$') {
            text.push('$');
            rest = r;
            continue;
        }
        let len = after.char_indices().find(|&(_, c)| !(c.is_ascii_alphanumeric() || c == '_')).map_or(after.len(), |(j, _)| j);
        let name = &after[..len];
        if !is_ident(name) {
            return Err(format!("'{s}': $ sin nombre de parámetro detrás (usa $$ para un $)"));
        }
        text.push_str(&as_text(vars.get(name).ok_or_else(|| unknown(name, vars))?));
        rest = &after[len..];
    }
    text.push_str(rest);
    let Some(expr) = text.strip_prefix('=') else { return Ok(Json::String(text)) };
    let prog = Field::new(expr).compile(&Env::default()).map_err(|e| format!("'{s}' → '{expr}': {e}"))?;
    Ok(match prog.eval(&Inputs::default()) {
        Value::Number(x) => number_json(x),
        Value::Vector(v) => json!([v.x, v.y, v.z]),
    })
}

fn unknown(name: &str, vars: &Map<String, Json>) -> String {
    let names: Vec<&str> = vars.keys().map(String::as_str).collect();
    format!("${name} no es un parámetro del plugin (hay: {})", names.join(", "))
}

fn substitute(j: &Json, vars: &Map<String, Json>) -> Result<Json, String> {
    Ok(match j {
        Json::String(s) => substitute_str(s, vars)?,
        Json::Array(a) => Json::Array(a.iter().map(|x| substitute(x, vars)).collect::<Result<_, _>>()?),
        Json::Object(m) => {
            Json::Object(m.iter().map(|(k, v)| Ok((k.clone(), substitute(v, vars)?))).collect::<Result<_, String>>()?)
        }
        other => other.clone(),
    })
}

/// Las ops de un plugin de ops con los valores puestos (`$select` es la
/// selección de la op).
pub fn expand(p: &Plugin, values: &Map<String, Json>, select: &Selection) -> Result<Vec<Op>, String> {
    let Kind::Ops(template) = &p.kind else { return Err(format!("el plugin '{}' es un programa", p.name)) };
    let mut vars = values.clone();
    vars.insert("select".into(), serde_json::to_value(select).map_err(|e| e.to_string())?);
    template
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let at = |e: String| format!("op {i} del plugin '{}': {e}", p.name);
            let op: Op = serde_json::from_value(substitute(t, &vars).map_err(at)?).map_err(|e| at(e.to_string()))?;
            if matches!(op, Op::Import { .. }) || !op.object_refs().is_empty() {
                return Err(at(format!("{} no puede ir en un plugin (lee archivos u otros objetos)", op.name())));
            }
            op.validate().map_err(at)?;
            Ok(op)
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Evaluación.

thread_local! {
    static DEPTH: Cell<usize> = const { Cell::new(0) };
}

/// Un nivel más de plugins dentro de plugins mientras vive.
struct Nested;

impl Nested {
    fn enter(name: &str) -> Result<Nested, String> {
        let d = DEPTH.with(|d| d.get());
        if d >= MAX_DEPTH {
            return Err(format!("plugin '{name}': más de {MAX_DEPTH} plugins uno dentro de otro (¿se usan en ciclo?)"));
        }
        DEPTH.with(|c| c.set(d + 1));
        Ok(Nested)
    }
}

impl Drop for Nested {
    fn drop(&mut self) {
        DEPTH.with(|c| c.set(c.get().saturating_sub(1)));
    }
}

/// Aplica la op `plugin`.
pub fn apply(
    mesh: &mut Mesh,
    name: &str,
    params: &BTreeMap<String, Json>,
    select: &Selection,
    ctx: Context,
) -> Result<(), String> {
    let _nested = Nested::enter(name)?;
    let p = find(ctx.base_dir, name)?;
    let values = p.values(params)?;
    match &p.kind {
        Kind::Ops(_) => {
            for (i, op) in expand(&p, &values, select)?.iter().enumerate() {
                eval::apply_op_with(mesh, op, ctx).map_err(|e| format!("op {i} del plugin ({}): {e}", op.name()))?;
            }
            Ok(())
        }
        Kind::Command { argv, reads_mesh, timeout } => {
            if !p.trusted {
                return Err(format!(
                    "el plugin '{name}' es un programa en la carpeta de la escena ({}): por seguridad solo se \
                     ejecutan los de las carpetas del usuario ({}); cópialo ahí si confías en él",
                    p.dir.display(),
                    user_folders().iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join(", ")
                ));
            }
            let mut input = json!({ "params": values });
            if *reads_mesh {
                mesh.split_holes();
                let selected = if select.is_all() {
                    vec![true; mesh.faces.len()]
                } else {
                    crate::select::select_required(mesh, select)?
                };
                input["mesh"] = to_wire(mesh, &selected);
            }
            let out = run_program(&p, argv, &input, *timeout)?;
            let at = |e: String| format!("plugin '{name}': {e}");
            let Json::Object(mut out) = out else { return Err(at("la salida debe ser un objeto {add} o {mesh}".into())) };
            match (out.remove("add"), out.remove("mesh")) {
                (Some(add), None) => {
                    let part = from_wire(&add, mesh).map_err(at)?;
                    mesh.append(&part);
                }
                (None, Some(m)) => *mesh = from_wire(&m, mesh).map_err(at)?,
                _ => return Err(at("la salida necesita add (se añade) o mesh (sustituye a la malla), uno de los dos".into())),
            }
            Ok(())
        }
    }
}

/// La malla en el formato de los programas.
fn to_wire(mesh: &Mesh, selected: &[bool]) -> Json {
    let vertices: Vec<Json> = mesh.positions.iter().map(|p| json!([p.x, p.y, p.z])).collect();
    let faces: Vec<Json> = mesh
        .faces
        .iter()
        .zip(selected)
        .map(|(f, &sel)| {
            let mut o = Map::new();
            o.insert("verts".into(), json!(f.verts));
            if !f.tags.is_empty() {
                let tags: Vec<&str> = f.tags.iter().map(|&t| mesh.tag_names[t as usize].as_str()).collect();
                o.insert("tags".into(), json!(tags));
            }
            if let Some(m) = f.material {
                o.insert("material".into(), json!(mesh.material_names[m as usize]));
            }
            if let Some(uv) = f.uvs() {
                o.insert("uv".into(), json!(uv.iter().map(|u| [u.x, u.y]).collect::<Vec<_>>()));
            }
            if let Some(c) = f.colors() {
                o.insert("color".into(), json!(c));
            }
            o.insert("selected".into(), json!(sel));
            Json::Object(o)
        })
        .collect();
    json!({ "vertices": vertices, "faces": faces })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireMesh {
    vertices: Vec<[f64; 3]>,
    faces: Vec<WireFace>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WireFace {
    verts: Vec<u32>,
    /// Contornos interiores, en sentido contrario a `verts`.
    #[serde(default)]
    holes: Vec<Vec<u32>>,
    #[serde(default)]
    tags: Vec<String>,
    #[serde(default)]
    material: Option<String>,
    #[serde(default)]
    uv: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    color: Option<Vec<Vec<f32>>>,
    #[serde(default)]
    from: Option<usize>,
    /// Se acepta (y se ignora) para poder devolver la malla recibida.
    #[serde(default, rename = "selected")]
    _selected: Option<bool>,
}

/// La malla que devuelve un programa. `from` copia de una cara de `input`
/// sus etiquetas, material y sombreado y, si tiene las mismas esquinas, su
/// UV, color y máscaras (lo que la cara no dé).
fn from_wire(j: &Json, input: &Mesh) -> Result<Mesh, String> {
    let w: WireMesh = serde_json::from_value(j.clone()).map_err(|e| format!("malla de la salida: {e}"))?;
    let mut mesh = Mesh::new();
    for (i, v) in w.vertices.iter().enumerate() {
        if v.iter().any(|x| !x.is_finite()) {
            return Err(format!("el vértice {i} no es finito"));
        }
        mesh.add_vertex(DVec3::from_array(*v));
    }
    if w.faces.iter().any(|f| f.from.is_some()) {
        mesh.mask_names = input.mask_names.clone();
    }
    let n = mesh.positions.len();
    for (i, wf) in w.faces.into_iter().enumerate() {
        let at = |e: String| format!("cara {i}: {e}");
        if wf.verts.len() < 3 || wf.holes.iter().any(|h| h.len() < 3) {
            return Err(at("cada contorno necesita al menos 3 vértices".into()));
        }
        if let Some(v) = wf.verts.iter().chain(wf.holes.iter().flatten()).find(|&&v| v as usize >= n) {
            return Err(at(format!("el vértice {v} no existe (hay {n})")));
        }
        let corners = wf.verts.len() + wf.holes.iter().map(Vec::len).sum::<usize>();
        let mut face = Face::new(wf.verts);
        face.holes = wf.holes;
        if let Some(src) = wf.from {
            let s = input.faces.get(src).ok_or_else(|| at(format!("from {src}: no hay esa cara en la malla recibida")))?;
            for &t in &s.tags {
                let id = mesh.tag_id(&input.tag_names[t as usize]);
                face.add_tag(id);
            }
            face.material = s.material.map(|m| mesh.material_id(&input.material_names[m as usize]));
            face.shading = s.shading;
            if s.corner_count() == corners {
                face.uv = s.uv.clone();
                face.color = s.color.clone();
                face.mask = s.mask.clone();
            }
        }
        for t in &wf.tags {
            if t.trim().is_empty() {
                return Err(at("etiqueta vacía".into()));
            }
            let id = mesh.tag_id(t);
            face.add_tag(id);
        }
        if let Some(m) = &wf.material {
            face.material = Some(mesh.material_id(m));
        }
        if let Some(uv) = wf.uv {
            if uv.len() != corners {
                return Err(at(format!("uv tiene {} esquinas y la cara {corners} (verts y holes)", uv.len())));
            }
            face.uv = uv.into_iter().map(DVec2::from_array).collect();
        }
        if let Some(c) = wf.color {
            if c.len() != corners || c.iter().any(|c| !(3..=4).contains(&c.len())) {
                return Err(at(format!("color necesita [r, g, b] o [r, g, b, a] por cada una de las {corners} esquinas")));
            }
            face.color = c.iter().map(|c| [c[0], c[1], c[2], c.get(3).copied().unwrap_or(1.0)]).collect();
        }
        mesh.faces.push(face);
    }
    Ok(mesh)
}

/// Ejecuta el programa con `input` en la entrada estándar y lee su salida.
fn run_program(p: &Plugin, argv: &[String], input: &Json, timeout: Duration) -> Result<Json, String> {
    let local = p.dir.join(&argv[0]);
    let program = if local.is_file() { local } else { PathBuf::from(&argv[0]) };
    let mut child = Command::new(&program)
        .args(&argv[1..])
        .current_dir(&p.dir)
        .env("MODELEASY_PLUGIN_DIR", &p.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("plugin '{}': no se pudo ejecutar {}: {e}", p.name, program.display()))?;
    let data = serde_json::to_vec(input).map_err(|e| e.to_string())?;
    let mut stdin = child.stdin.take().expect("entrada");
    // Si el programa no lee toda la entrada, la escritura falla: da igual.
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let mut stdout = child.stdout.take().expect("salida");
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        out
    });
    let mut stderr = child.stderr.take().expect("errores");
    let errors = std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stderr.read_to_end(&mut out);
        out
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() > timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "plugin '{}': el programa tardó más de {} s (timeout en el manifiesto)",
                    p.name,
                    timeout.as_secs_f64()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(2)),
            Err(e) => return Err(format!("plugin '{}': {e}", p.name)),
        }
    };
    let _ = writer.join();
    let out = reader.join().unwrap_or_default();
    let err = String::from_utf8_lossy(&errors.join().unwrap_or_default()).into_owned();
    let tail = || {
        let lines: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
        lines[lines.len().saturating_sub(8)..].join("\n")
    };
    if !status.success() {
        return Err(format!("plugin '{}': el programa terminó con error ({status}):\n{}", p.name, tail()));
    }
    serde_json::from_slice(&out).map_err(|e| {
        let t = tail();
        format!("plugin '{}': la salida no es JSON ({e}){}", p.name, if t.is_empty() { String::new() } else { format!("\n{t}") })
    })
}

// ---------------------------------------------------------------------------
// Versiones (caché) y archivos que vigilar.

/// Plugins que usa una op `plugin`: el suyo y, si es de ops, los que usan
/// sus ops (con esos valores), en orden. Los que no se encuentran no están.
fn used(base_dir: Option<&Path>, name: &str, params: &BTreeMap<String, Json>, depth: usize, out: &mut Vec<Plugin>) {
    let Ok(p) = find(base_dir, name) else { return };
    if depth < MAX_DEPTH && !out.contains(&p) {
        if let Ok(ops) = p.values(params).and_then(|v| expand(&p, &v, &Selection::default())) {
            for op in &ops {
                if let Op::Plugin { name, params, .. } = op {
                    used(base_dir, name, params, depth + 1, out);
                }
            }
        }
    }
    if !out.contains(&p) {
        out.push(p);
    }
}

/// Versión de lo que lee una op `plugin` (sus archivos y los de los plugins
/// que usa); None si alguno no se puede leer.
pub fn stamp(base_dir: Option<&Path>, name: &str, params: &BTreeMap<String, Json>) -> Option<Stamp> {
    let mut plugins = Vec::new();
    used(base_dir, name, params, 0, &mut plugins);
    if plugins.is_empty() {
        // Sin plugin: la op falla al evaluarla (y su error lista los que hay).
        return Some((SystemTime::UNIX_EPOCH, 0));
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut newest = SystemTime::UNIX_EPOCH;
    for p in &plugins {
        let s = p.own_stamp()?;
        s.hash(&mut h);
        newest = newest.max(s.0);
    }
    Some((newest, h.finish()))
}

/// Las ops `plugin` de la escena (de los objetos y de sus formas clave).
fn scene_ops(doc: &Document) -> impl Iterator<Item = &Op> {
    doc.objects
        .iter()
        .flat_map(|o| o.ops.iter().chain(o.shape_keys.iter().flat_map(|k| k.ops.iter())))
        .filter(|op| matches!(op, Op::Plugin { .. }))
}

/// Versión de cada op `plugin` de la escena (por su JSON), para saber si una
/// malla de una evaluación anterior sigue valiendo.
pub fn scene_stamps(doc: &Document) -> std::collections::HashMap<String, Option<Stamp>> {
    scene_ops(doc)
        .filter_map(|op| {
            let Op::Plugin { name, params, .. } = op else { return None };
            Some((op.to_line(), stamp(doc.base_dir.as_deref(), name, params)))
        })
        .collect()
}

/// Archivos de los plugins que usa la escena (para vigilarlos).
pub fn scene_files(doc: &Document) -> Vec<PathBuf> {
    let mut plugins = Vec::new();
    for op in scene_ops(doc) {
        if let Op::Plugin { name, params, .. } = op {
            used(doc.base_dir.as_deref(), name, params, 0, &mut plugins);
        }
    }
    let mut out: Vec<PathBuf> = plugins.iter().flat_map(Plugin::files).collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests;
