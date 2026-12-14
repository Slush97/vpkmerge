//! The game's own schema for KV3 resources: validate a decoded tree against the
//! classes the game DLLs declare, set one value at a path under the same checks,
//! and describe a class for generated editor panels and tool descriptions.
//!
//! The schema is the per-build JSON that `tools/csdk-native/schema/parse_schemas.py`
//! writes from `GameTracking-Deadlock`'s `DumpSource2` headers: one file per module,
//! each holding `classes` (parents, metadata, fields with type, metadata and
//! default) and `enums`. [`Schema::load`] reads every module in a directory;
//! [`Schema::load_default`] takes the directory from `VPKMERGE_SCHEMA_DIR`.
//!
//! Paths address a value from the root object. Field names are joined with `.`;
//! a list item is selected with `[N]` (0-based index) or, when items carry a
//! `_class`, with `[ClassName]` (the only item of that class) or `[ClassName#N]`
//! (the Nth item of that class, 0-based):
//! `m_Operators[C_OP_FadeAndKill].m_flEndAlpha`,
//! `m_Initializers[C_INIT_InitFloat#1].m_InputValue.m_flRandomMax`,
//! `m_Renderers[C_OP_RenderSprites].m_vecTexturesInput[0].m_hTexture`.
//! Class selectors survive items being added or reordered elsewhere in the list,
//! so findings and changes always report paths in that form.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{bail, Context, Result};
use morphic::kv3::Value;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value as Json};

use crate::soundevents::{value_from_json, value_to_json};

/// Environment variable naming the schema directory for [`Schema::load_default`].
pub const SCHEMA_DIR_ENV: &str = "VPKMERGE_SCHEMA_DIR";

/// Keys an object may carry besides its class's fields.
const META_KEYS: &[&str] = &["_class"];

/// Types particle files use that no dumped module defines, written from the KV3
/// layout of the shipped files. They load after the dumps, so a later dump that
/// carries the real definition wins. Names without a `C` prefix are ours.
const SUPPLEMENT: &str = r#"{"classes": {
  "CPiecewiseCurve": {"metadata": {"vpkmergeSupplement": true}, "fields": [
    {"name": "m_spline", "type": "CUtlVector< PiecewiseCurveKey >"},
    {"name": "m_tangents", "type": "CUtlVector< PiecewiseCurveTangent >"},
    {"name": "m_vDomainMins", "type": "Vector2D"},
    {"name": "m_vDomainMaxs", "type": "Vector2D"}]},
  "PiecewiseCurveKey": {"metadata": {"vpkmergeSupplement": true}, "fields": [
    {"name": "x", "type": "float32"},
    {"name": "y", "type": "float32"},
    {"name": "m_flSlopeIncoming", "type": "float32"},
    {"name": "m_flSlopeOutgoing", "type": "float32"}]},
  "PiecewiseCurveTangent": {"metadata": {"vpkmergeSupplement": true}, "fields": [
    {"name": "m_nIncomingTangent", "type": "CUtlString"},
    {"name": "m_nOutgoingTangent", "type": "CUtlString"}]},
  "CColorGradient": {"metadata": {"vpkmergeSupplement": true}, "fields": [
    {"name": "m_Stops", "type": "CUtlVector< ColorGradientStop >"}]},
  "ColorGradientStop": {"metadata": {"vpkmergeSupplement": true}, "fields": [
    {"name": "m_flPosition", "type": "float32"},
    {"name": "m_Color", "type": "Color"}]}
}}"#;

/// Particle input structs the files may also write as a bare literal: a number
/// for a float input, a vector for a vec input, a control point for a transform.
const LITERAL_INPUTS: &[(&str, Ty<'static>)] = &[
    ("CParticleFloatInput", Ty::Float),
    ("CParticleVecInput", Ty::Floats(3)),
    ("CParticleTransformInput", Ty::Int),
];

#[derive(Deserialize)]
struct ModuleFile {
    build: Option<String>,
    #[serde(default)]
    classes: HashMap<String, Class>,
    #[serde(default)]
    enums: HashMap<String, Enum>,
}

#[derive(Deserialize)]
struct Class {
    #[serde(default)]
    parents: Vec<String>,
    #[serde(default)]
    metadata: Map<String, Json>,
    #[serde(default)]
    fields: Vec<Field>,
}

#[derive(Deserialize)]
struct Field {
    name: String,
    #[serde(rename = "type")]
    ty: String,
    #[serde(default)]
    metadata: Map<String, Json>,
    default: Option<Json>,
}

#[derive(Deserialize)]
struct Enum {
    #[serde(default)]
    members: Vec<Member>,
}

#[derive(Deserialize)]
struct Member {
    name: String,
    value: Json,
    #[serde(default)]
    metadata: Map<String, Json>,
}

impl Member {
    fn value(&self) -> Option<i128> {
        self.value
            .as_i64()
            .map(i128::from)
            .or_else(|| self.value.as_u64().map(i128::from))
    }
}

/// The parsed schema of one game build.
pub struct Schema {
    build: Option<String>,
    classes: HashMap<String, Class>,
    enums: HashMap<String, Enum>,
    subclasses: HashMap<String, Vec<String>>,
}

/// What a finding says is wrong.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum FindingKind {
    /// `_class` names a class the schema doesn't have.
    UnknownClass,
    /// `_class` names a class that isn't the declared type or derived from it.
    ClassMismatch,
    /// A key that is no field of the object's class or its ancestors.
    UnknownField,
    /// A value of the wrong shape for its field (string for a number, ...).
    TypeMismatch,
    /// An enum value that is no member of the enum.
    UnknownEnumValue,
    /// A field type the validator can't resolve, so its value went unchecked.
    UnknownType,
}

impl FindingKind {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::UnknownClass => "unknown-class",
            Self::ClassMismatch => "class-mismatch",
            Self::UnknownField => "unknown-field",
            Self::TypeMismatch => "type-mismatch",
            Self::UnknownEnumValue => "unknown-enum-value",
            Self::UnknownType => "unknown-type",
        }
    }
}

/// One problem in a validated tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub path: String,
    pub kind: FindingKind,
    pub detail: String,
}

/// One value set by [`Schema::set`]: the canonical path, the value it replaced
/// (`None` when the field was unset, so the game used the default) and the new
/// value. Serialized as one JSON object, it is a recipe line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old: Option<Json>,
    pub new: Json,
}

/// A class as an editor panel sees it.
#[derive(Debug, Clone, Serialize)]
pub struct ClassInfo {
    pub name: String,
    /// Every ancestor, nearest first.
    pub ancestors: Vec<String>,
    /// Classes derived from this one, directly or not, sorted.
    pub subclasses: Vec<String>,
    pub metadata: Map<String, Json>,
    /// Fields of the root-most ancestor first, in declaration order.
    pub fields: Vec<FieldInfo>,
}

/// One field of a [`ClassInfo`].
#[derive(Debug, Clone, Serialize)]
pub struct FieldInfo {
    pub name: String,
    /// The schema's type string (`CPerParticleFloatInput`, `CUtlVector< ... >`).
    #[serde(rename = "type")]
    pub ty: String,
    /// What the value looks like in KV3: `bool`, `int`, `float`, `string`,
    /// `resource`, `vector2`/`vector3`/`vector4`, `color`, `enum`, `object`,
    /// `polymorphic`, `list`, `any` or `unknown`. Particle inputs are
    /// `float-input`, `vec-input` or `transform-input`: an object, or the bare
    /// literal (number, vector, control point) the files often store instead.
    pub kind: &'static str,
    pub declared_in: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<Json>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friendly_name: Option<String>,
    /// The editor group, from `MPropertyGroupName` or the running
    /// `MPropertyStartGroup` of the declaring class (leading `+` dropped).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// `MPropertySuppressExpr`: hide the field while this holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_if: Option<String>,
    /// `MPropertyReadonlyExpr`: read-only while this holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readonly_if: Option<String>,
    /// `MPropertySuppressField`: never shown by Valve's editors.
    pub hidden: bool,
    /// `MParticleAdvancedField`.
    pub advanced: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort_priority: Option<i64>,
    /// Members of an enum field, in declaration order.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enum_members: Option<Vec<EnumMemberInfo>>,
    /// Every metadata entry, raw.
    pub metadata: Map<String, Json>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnumMemberInfo {
    pub name: String,
    pub value: Json,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub friendly_name: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Ty<'a> {
    Any,
    Bool,
    Int,
    Float,
    Str,
    Resource,
    Floats(usize),
    Color,
    List(&'a str),
    Ptr(&'a str),
    Named(&'a str),
}

fn parse_ty(s: &str) -> Ty<'_> {
    let s = s.trim();
    if let Some(inner) = s.strip_suffix('*') {
        return Ty::Ptr(inner.trim());
    }
    if let (Some(open), Some(inner)) = (s.find('<'), s.strip_suffix('>')) {
        let head = s[..open].trim();
        let arg = first_arg(&inner[open + 1..]);
        return match head {
            "CUtlVector"
            | "CUtlLeanVector"
            | "CNetworkUtlVectorBase"
            | "CUtlVectorFixedGrowable"
            | "CUtlVectorEmbeddedNetworkVar" => Ty::List(arg),
            "CStrongHandle" | "CWeakHandle" | "CStrongHandleCopyable" | "CResourceNameTyped" => {
                Ty::Resource
            }
            _ => Ty::Named(s),
        };
    }
    if let Some(bits) = s.strip_prefix("bitfield:") {
        return if bits == "1" { Ty::Bool } else { Ty::Int };
    }
    if let (Some(open), true) = (s.find('['), s.ends_with(']')) {
        let elem = s[..open].trim();
        return if elem == "char" {
            Ty::Str
        } else {
            Ty::List(elem)
        };
    }
    match s {
        "bool" => Ty::Bool,
        "int8" | "int16" | "int32" | "int64" | "uint8" | "uint16" | "uint32" | "uint64"
        | "ParticleParamID_t" => Ty::Int,
        "float32" | "float64" => Ty::Float,
        "CUtlString"
        | "CUtlSymbolLarge"
        | "CGlobalSymbol"
        | "CUtlStringToken"
        | "CParticleNamedValueRef" => Ty::Str,
        "CPulseValueFullType" => Ty::Named("PulseValueType_t"),
        "KeyValues3" => Ty::Any,
        "Vector2D" => Ty::Floats(2),
        "Vector" | "QAngle" | "RadianEuler" => Ty::Floats(3),
        "Vector4D" | "Quaternion" => Ty::Floats(4),
        "Color" => Ty::Color,
        _ => Ty::Named(s),
    }
}

fn first_arg(args: &str) -> &str {
    let mut depth = 0i32;
    for (i, c) in args.char_indices() {
        match c {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => return args[..i].trim(),
            _ => {}
        }
    }
    args.trim()
}

#[derive(Debug, Clone, PartialEq)]
enum Sel {
    Field(String),
    Index(usize),
    Class(String, Option<usize>),
}

fn format_path(sels: &[Sel]) -> String {
    let mut out = String::new();
    for sel in sels {
        match sel {
            Sel::Field(name) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(name);
            }
            Sel::Index(i) => {
                let _ = write!(out, "[{i}]");
            }
            Sel::Class(name, None) => {
                let _ = write!(out, "[{name}]");
            }
            Sel::Class(name, Some(n)) => {
                let _ = write!(out, "[{name}#{n}]");
            }
        }
    }
    out
}

fn parse_path(path: &str) -> Result<Vec<Sel>> {
    let mut sels = Vec::new();
    let mut rest = path.trim();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('[') {
            let end = after
                .find(']')
                .with_context(|| format!("unclosed [ in path {path:?}"))?;
            let inner = after[..end].trim();
            sels.push(if let Ok(i) = inner.parse::<usize>() {
                Sel::Index(i)
            } else if let Some((class, n)) = inner.split_once('#') {
                let n = n
                    .parse()
                    .with_context(|| format!("bad ordinal in [{inner}] of {path:?}"))?;
                Sel::Class(class.to_string(), Some(n))
            } else if inner.is_empty() {
                bail!("empty [] in path {path:?}");
            } else {
                Sel::Class(inner.to_string(), None)
            });
            rest = &after[end + 1..];
        } else {
            rest = rest.strip_prefix('.').unwrap_or(rest);
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            if end == 0 {
                bail!("empty field name in path {path:?}");
            }
            sels.push(Sel::Field(rest[..end].to_string()));
            rest = &rest[end..];
        }
    }
    if sels.is_empty() {
        bail!("empty path");
    }
    Ok(sels)
}

fn class_of(v: &Value) -> Option<&str> {
    v.get("_class").and_then(Value::as_str)
}

/// The stable selector of every item of a list: `[Class]` when the item's class
/// is unique in the list, `[Class#N]` otherwise, `[N]` for items without one.
fn selectors(items: &[Value]) -> Vec<Sel> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for item in items {
        if let Some(c) = class_of(item) {
            *counts.entry(c).or_default() += 1;
        }
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    items
        .iter()
        .enumerate()
        .map(|(i, item)| match class_of(item) {
            Some(c) if counts[c] == 1 => Sel::Class(c.to_string(), None),
            Some(c) => {
                let n = seen.entry(c).or_default();
                *n += 1;
                Sel::Class(c.to_string(), Some(*n - 1))
            }
            None => Sel::Index(i),
        })
        .collect()
}

fn resolve(items: &[Value], sel: &Sel) -> Result<usize> {
    match sel {
        Sel::Index(i) if *i < items.len() => Ok(*i),
        Sel::Index(i) => bail!("index [{i}] is past the end of a list of {}", items.len()),
        Sel::Class(class, ordinal) => {
            let matches: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, v)| class_of(v) == Some(class.as_str()))
                .map(|(i, _)| i)
                .collect();
            match (ordinal, matches.len()) {
                (None, 1) => Ok(matches[0]),
                (None, 0) => bail!("no {class} in the list"),
                (None, n) => bail!("{n} items are {class}: select one with [{class}#N]"),
                (Some(n), len) if *n < len => Ok(matches[*n]),
                (Some(n), len) => bail!("[{class}#{n}] asked for, but the list has {len} {class}"),
            }
        }
        Sel::Field(_) => unreachable!("list selectors only"),
    }
}

fn kind_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "bool",
        Value::Int(_) | Value::UInt(_) => "int",
        Value::Double(_) => "float",
        Value::String(_) => "string",
        Value::Binary(_) => "binary",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn is_number(v: &Value) -> bool {
    matches!(v, Value::Int(_) | Value::UInt(_) | Value::Double(_))
}

fn meta_str<'a>(metadata: &'a Map<String, Json>, key: &str) -> Option<&'a str> {
    metadata.get(key).and_then(Json::as_str)
}

struct Walker<'s> {
    schema: &'s Schema,
    path: Vec<Sel>,
    out: Vec<Finding>,
}

impl Walker<'_> {
    fn report(&mut self, kind: FindingKind, detail: String) {
        self.out.push(Finding {
            path: format_path(&self.path),
            kind,
            detail,
        });
    }

    fn check(&mut self, v: &Value, ty: Ty<'_>) {
        let ok = match ty {
            Ty::Any => true,
            Ty::Bool => matches!(v, Value::Bool(_)),
            Ty::Int => matches!(v, Value::Int(_) | Value::UInt(_)),
            Ty::Float => is_number(v),
            Ty::Str | Ty::Resource => matches!(v, Value::String(_)),
            Ty::Floats(n) => v
                .as_array()
                .is_some_and(|a| a.len() == n && a.iter().all(is_number)),
            Ty::Color => v
                .as_array()
                .is_some_and(|a| (3..=4).contains(&a.len()) && a.iter().all(is_number)),
            Ty::List(elem) => {
                let Some(items) = v.as_array() else {
                    return self.mismatch(v, "a list");
                };
                let elem = parse_ty(elem);
                for (item, sel) in items.iter().zip(selectors(items)) {
                    self.path.push(sel);
                    self.check(item, elem);
                    self.path.pop();
                }
                true
            }
            Ty::Ptr(_) if matches!(v, Value::Null) => true,
            Ty::Ptr(name) | Ty::Named(name) => return self.check_named(v, name),
        };
        if !ok {
            self.mismatch(v, &want(ty));
        }
    }

    fn mismatch(&mut self, v: &Value, want: &str) {
        self.report(
            FindingKind::TypeMismatch,
            format!("expected {want}, found {}", kind_name(v)),
        );
    }

    fn check_named(&mut self, v: &Value, name: &str) {
        if let Some(e) = self.schema.enums.get(name) {
            let known = match v {
                Value::String(s) => e
                    .members
                    .iter()
                    .any(|m| &m.name == s || s.parse::<i128>().is_ok_and(|n| m.value() == Some(n))),
                Value::Int(i) => e.members.iter().any(|m| m.value() == Some(i128::from(*i))),
                Value::UInt(u) => e.members.iter().any(|m| m.value() == Some(i128::from(*u))),
                _ => return self.mismatch(v, &format!("a {name} name")),
            };
            if !known {
                self.report(
                    FindingKind::UnknownEnumValue,
                    format!("{} is no member of {name}", value_to_json(v)),
                );
            }
            return;
        }
        let Some(class) = self.schema.classes.get(name) else {
            return self.report(FindingKind::UnknownType, format!("unresolved type {name}"));
        };
        if class.metadata.contains_key("MIsBoxedIntegerType") {
            if !matches!(v, Value::Int(_) | Value::UInt(_)) {
                self.mismatch(v, &format!("an integer ({name})"));
            }
            return;
        }
        if class.metadata.contains_key("MIsBoxedFloatType") {
            if !is_number(v) {
                self.mismatch(v, &format!("a number ({name})"));
            }
            return;
        }
        let Some(pairs) = v.as_object() else {
            return match self.schema.literal_input(name) {
                Some(literal) => self.check(v, literal),
                None => self.mismatch(v, &format!("a {name} object")),
            };
        };
        let actual = match class_of(v) {
            Some(c) if !self.schema.classes.contains_key(c) => {
                return self.report(FindingKind::UnknownClass, format!("unknown class {c}"));
            }
            Some(c) => {
                if !self.schema.is_a(c, name) {
                    self.report(FindingKind::ClassMismatch, format!("{c} is not a {name}"));
                }
                c
            }
            None => name,
        };
        for (key, child) in pairs {
            if META_KEYS.contains(&key.as_str()) {
                continue;
            }
            self.path.push(Sel::Field(key.clone()));
            match self.schema.field(actual, key) {
                Some((_, field)) => self.check(child, parse_ty(&field.ty)),
                None => self.report(
                    FindingKind::UnknownField,
                    format!("{actual} has no field {key}"),
                ),
            }
            self.path.pop();
        }
    }
}

impl Schema {
    /// Read every module file (`*.json` except `index.json`) in `dir`.
    pub fn load(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .with_context(|| format!("reading schema dir {}", dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| {
                p.extension().is_some_and(|e| e == "json")
                    && p.file_name().is_some_and(|n| n != "index.json")
            })
            .collect();
        paths.sort();
        if paths.is_empty() {
            bail!("no schema modules in {}", dir.display());
        }
        let mut schema = Self {
            build: None,
            classes: HashMap::new(),
            enums: HashMap::new(),
            subclasses: HashMap::new(),
        };
        for path in paths {
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("reading {}", path.display()))?;
            let module: ModuleFile = serde_json::from_str(&text)
                .with_context(|| format!("parsing {}", path.display()))?;
            schema.build = schema.build.or(module.build);
            for (name, class) in module.classes {
                schema.classes.entry(name).or_insert(class);
            }
            for (name, e) in module.enums {
                schema.enums.entry(name).or_insert(e);
            }
        }
        let supplement: ModuleFile =
            serde_json::from_str(SUPPLEMENT).expect("SUPPLEMENT is valid JSON");
        for (name, class) in supplement.classes {
            schema.classes.entry(name).or_insert(class);
        }
        for (name, class) in &schema.classes {
            for parent in &class.parents {
                schema
                    .subclasses
                    .entry(parent.clone())
                    .or_default()
                    .push(name.clone());
            }
        }
        Ok(schema)
    }

    /// [`load`](Self::load) the directory named by `VPKMERGE_SCHEMA_DIR`.
    pub fn load_default() -> Result<Self> {
        let dir = std::env::var_os(SCHEMA_DIR_ENV)
            .with_context(|| format!("set {SCHEMA_DIR_ENV} to a parsed schema directory"))?;
        Self::load(dir)
    }

    /// The game build the schema was dumped from.
    #[must_use]
    pub fn build(&self) -> Option<&str> {
        self.build.as_deref()
    }

    #[must_use]
    pub fn has_class(&self, name: &str) -> bool {
        self.classes.contains_key(name)
    }

    /// Whether `class` is `base` or derives from it.
    #[must_use]
    pub fn is_a(&self, class: &str, base: &str) -> bool {
        class == base
            || self
                .classes
                .get(class)
                .is_some_and(|c| c.parents.iter().any(|p| self.is_a(p, base)))
    }

    /// The bare-literal form a particle input class also accepts, if any.
    fn literal_input(&self, class: &str) -> Option<Ty<'static>> {
        LITERAL_INPUTS
            .iter()
            .find(|(base, _)| self.is_a(class, base))
            .map(|(_, literal)| *literal)
    }

    /// Every class derived from `base`, directly or not, sorted.
    #[must_use]
    pub fn subclasses(&self, base: &str) -> Vec<&str> {
        let mut out = Vec::new();
        let mut stack = vec![base];
        while let Some(name) = stack.pop() {
            for child in self.subclasses.get(name).into_iter().flatten() {
                out.push(child.as_str());
                stack.push(child);
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn field<'a>(&'a self, class: &str, name: &str) -> Option<(&'a str, &'a Field)> {
        let (owner, c) = self.classes.get_key_value(class)?;
        if let Some(f) = c.fields.iter().find(|f| f.name == name) {
            return Some((owner, f));
        }
        c.parents.iter().find_map(|p| self.field(p, name))
    }

    fn ancestors(&self, class: &str) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        let mut queue = vec![class];
        while let Some(name) = queue.pop() {
            for parent in self.classes.get(name).into_iter().flat_map(|c| &c.parents) {
                if !out.contains(parent) {
                    out.push(parent.clone());
                    queue.insert(0, parent);
                }
            }
        }
        out
    }

    /// Validate a tree whose root object names its class in `_class` (every
    /// compiled particle system does).
    #[must_use]
    pub fn validate(&self, root: &Value) -> Vec<Finding> {
        let Some(class) = class_of(root) else {
            return vec![Finding {
                path: String::new(),
                kind: FindingKind::TypeMismatch,
                detail: "the root is not an object with a _class".into(),
            }];
        };
        self.validate_as(root, class)
    }

    /// Decode a compiled KV3 resource (`.vpcf_c`, ...) and [`validate`](Self::validate)
    /// its data.
    pub fn validate_resource(&self, bytes: &[u8]) -> Result<Vec<Finding>> {
        let root =
            morphic::decode_kv3_resource(bytes).context("decoding the resource's KV3 data")?;
        Ok(self.validate(&root))
    }

    /// Validate a tree as an instance of `class`.
    #[must_use]
    pub fn validate_as(&self, root: &Value, class: &str) -> Vec<Finding> {
        let mut walker = Walker {
            schema: self,
            path: Vec::new(),
            out: Vec::new(),
        };
        walker.check_named(root, class);
        walker.out
    }

    /// Set the value at `path` (module docs) to `value`, converted to the field's
    /// KV3 type and checked against the schema. A field the object doesn't carry
    /// yet is added. Nothing changes when the value doesn't fit.
    pub fn set(&self, root: &mut Value, path: &str, value: &Json) -> Result<Change> {
        let steps = parse_path(path)?;
        let root_class = class_of(root).context("the root is not an object with a _class")?;
        let (root_class, _) = self
            .classes
            .get_key_value(root_class)
            .with_context(|| format!("unknown root class {root_class}"))?;
        let mut ty = Ty::Named(root_class);
        let mut canonical = Vec::new();
        let (last, walk) = steps.split_last().expect("parse_path never returns empty");
        let mut cur = root;
        for sel in walk {
            let (next_ty, next) = self.step(cur, ty, sel, &mut canonical)?;
            ty = next_ty;
            cur = next;
        }
        let (old, new) = if let Sel::Field(name) = last {
            let class = self.object_class(cur, ty)?;
            let (_, field) = self
                .field(&class, name)
                .with_context(|| format!("{class} has no field {name}"))?;
            canonical.push(last.clone());
            let new = self.checked(value, parse_ty(&field.ty), &canonical)?;
            let Value::Object(pairs) = cur else {
                unreachable!("object_class checked the object");
            };
            let new_json = value_to_json(&new);
            if let Some((_, slot)) = pairs.iter_mut().find(|(k, _)| k == name) {
                (Some(value_to_json(&std::mem::replace(slot, new))), new_json)
            } else {
                pairs.push((name.clone(), new));
                (None, new_json)
            }
        } else {
            let (elem, items) = list_of(cur, ty)?;
            let i = resolve(items, last)?;
            canonical.push(selectors(items).swap_remove(i));
            let new = self.checked(value, elem, &canonical)?;
            let new_json = value_to_json(&new);
            (
                Some(value_to_json(&std::mem::replace(&mut items[i], new))),
                new_json,
            )
        };
        Ok(Change {
            path: format_path(&canonical),
            old,
            new,
        })
    }

    fn checked(&self, json: &Json, ty: Ty<'_>, at: &[Sel]) -> Result<Value> {
        let at_path = format_path(at);
        let v = self
            .to_value(json, ty)
            .with_context(|| format!("{at_path} rejected"))?;
        let mut walker = Walker {
            schema: self,
            path: at.to_vec(),
            out: Vec::new(),
        };
        walker.check(&v, ty);
        if !walker.out.is_empty() {
            let reasons: Vec<String> = walker
                .out
                .iter()
                .map(|f| format!("{}: {}", f.path, f.detail))
                .collect();
            bail!("{at_path} rejected: {}", reasons.join("; "));
        }
        Ok(v)
    }

    fn object_class(&self, v: &Value, ty: Ty<'_>) -> Result<String> {
        let declared = match ty {
            Ty::Ptr(name) | Ty::Named(name) if self.classes.contains_key(name) => name,
            _ => bail!("expected {}, found an object path", want(ty)),
        };
        if v.as_object().is_none() {
            bail!("expected a {declared} object, found {}", kind_name(v));
        }
        Ok(class_of(v).unwrap_or(declared).to_string())
    }

    fn step<'s, 'v>(
        &'s self,
        cur: &'v mut Value,
        ty: Ty<'s>,
        sel: &Sel,
        canonical: &mut Vec<Sel>,
    ) -> Result<(Ty<'s>, &'v mut Value)> {
        if let Sel::Field(name) = sel {
            let class = self.object_class(cur, ty)?;
            let (_, field) = self
                .field(&class, name)
                .with_context(|| format!("{class} has no field {name}"))?;
            canonical.push(sel.clone());
            let child = cur.get_mut(name).with_context(|| {
                format!(
                    "{} is unset: set the whole value instead",
                    format_path(canonical)
                )
            })?;
            return Ok((parse_ty(&field.ty), child));
        }
        let (elem, items) = list_of(cur, ty)?;
        let i = resolve(items, sel)?;
        canonical.push(selectors(items).swap_remove(i));
        Ok((elem, &mut items[i]))
    }

    fn to_value(&self, json: &Json, ty: Ty<'_>) -> Result<Value> {
        let want = |what: &str| format!("expected {what}, got {json}");
        Ok(match ty {
            Ty::Any => value_from_json(json.clone()),
            Ty::Bool => Value::Bool(json.as_bool().with_context(|| want("true or false"))?),
            Ty::Int => match (json.as_i64(), json.as_u64()) {
                (Some(i), _) => Value::Int(i),
                (None, Some(u)) => Value::UInt(u),
                _ => bail!(want("an integer")),
            },
            Ty::Float => Value::Double(json.as_f64().with_context(|| want("a number"))?),
            Ty::Str | Ty::Resource => {
                Value::String(json.as_str().with_context(|| want("a string"))?.to_string())
            }
            Ty::Floats(_) | Ty::Color => {
                let items = json.as_array().with_context(|| want("a list of numbers"))?;
                let float = matches!(ty, Ty::Floats(_));
                Value::Array(
                    items
                        .iter()
                        .map(|n| self.to_value(n, if float { Ty::Float } else { Ty::Int }))
                        .collect::<Result<_>>()?,
                )
            }
            Ty::List(elem) => {
                let items = json.as_array().with_context(|| want("a list"))?;
                let elem = parse_ty(elem);
                Value::Array(
                    items
                        .iter()
                        .map(|item| self.to_value(item, elem))
                        .collect::<Result<_>>()?,
                )
            }
            Ty::Ptr(_) if json.is_null() => Value::Null,
            Ty::Ptr(name) | Ty::Named(name) => self.named_value(json, name)?,
        })
    }

    fn named_value(&self, json: &Json, name: &str) -> Result<Value> {
        if self.enums.contains_key(name) {
            return Ok(value_from_json(json.clone()));
        }
        let class = self
            .classes
            .get(name)
            .with_context(|| format!("unresolved type {name}"))?;
        if class.metadata.contains_key("MIsBoxedIntegerType") {
            return self.to_value(json, Ty::Int);
        }
        if class.metadata.contains_key("MIsBoxedFloatType") {
            return self.to_value(json, Ty::Float);
        }
        let Some(map) = json.as_object() else {
            return match self.literal_input(name) {
                Some(literal) => self.to_value(json, literal),
                None => bail!("expected a {name} object, got {json}"),
            };
        };
        let actual = map.get("_class").and_then(Json::as_str).unwrap_or(name);
        let mut pairs = Vec::with_capacity(map.len());
        for (key, child) in map {
            let v = if META_KEYS.contains(&key.as_str()) {
                value_from_json(child.clone())
            } else {
                let (_, field) = self
                    .field(actual, key)
                    .with_context(|| format!("{actual} has no field {key}"))?;
                self.to_value(child, parse_ty(&field.ty))?
            };
            pairs.push((key.clone(), v));
        }
        Ok(Value::Object(pairs))
    }

    /// Describe `class` with every field it inherits, for generated panels and
    /// tool descriptions. `None` for an unknown class.
    #[must_use]
    pub fn describe(&self, class: &str) -> Option<ClassInfo> {
        let (name, c) = self.classes.get_key_value(class)?;
        let ancestors = self.ancestors(name);
        let mut fields = Vec::new();
        for owner in ancestors.iter().rev().chain(std::iter::once(name)) {
            let Some(oc) = self.classes.get(owner) else {
                continue;
            };
            let mut start_group: Option<String> = None;
            for f in &oc.fields {
                if let Some(g) = meta_str(&f.metadata, "MPropertyStartGroup") {
                    let g = g.trim_start_matches('+');
                    start_group = (!g.is_empty()).then(|| g.to_string());
                }
                fields.push(self.field_info(owner, f, start_group.clone()));
            }
        }
        Some(ClassInfo {
            name: name.clone(),
            ancestors,
            subclasses: self
                .subclasses(name)
                .into_iter()
                .map(str::to_string)
                .collect(),
            metadata: c.metadata.clone(),
            fields,
        })
    }

    fn field_info(&self, owner: &str, f: &Field, start_group: Option<String>) -> FieldInfo {
        let ty = parse_ty(&f.ty);
        let enum_def = match ty {
            Ty::Named(n) => self.enums.get(n),
            _ => None,
        };
        let kind = match ty {
            Ty::Any => "any",
            Ty::Bool => "bool",
            Ty::Int => "int",
            Ty::Float => "float",
            Ty::Str => "string",
            Ty::Resource => "resource",
            Ty::Floats(2) => "vector2",
            Ty::Floats(3) => "vector3",
            Ty::Floats(_) => "vector4",
            Ty::Color => "color",
            Ty::List(_) => "list",
            Ty::Ptr(_) => "polymorphic",
            Ty::Named(_) if enum_def.is_some() => "enum",
            Ty::Named(n) => match (self.classes.get(n), self.literal_input(n)) {
                (Some(c), _) if c.metadata.contains_key("MIsBoxedIntegerType") => "int",
                (Some(c), _) if c.metadata.contains_key("MIsBoxedFloatType") => "float",
                (Some(_), Some(Ty::Float)) => "float-input",
                (Some(_), Some(Ty::Int)) => "transform-input",
                (Some(_), Some(_)) => "vec-input",
                (Some(_), None) => "object",
                (None, _) => "unknown",
            },
        };
        FieldInfo {
            name: f.name.clone(),
            ty: f.ty.clone(),
            kind,
            declared_in: owner.to_string(),
            default: f.default.clone(),
            friendly_name: meta_str(&f.metadata, "MPropertyFriendlyName").map(str::to_string),
            group: meta_str(&f.metadata, "MPropertyGroupName")
                .map(|g| g.trim_start_matches('+').to_string())
                .or(start_group),
            description: meta_str(&f.metadata, "MPropertyDescription").map(str::to_string),
            hide_if: meta_str(&f.metadata, "MPropertySuppressExpr").map(str::to_string),
            readonly_if: meta_str(&f.metadata, "MPropertyReadonlyExpr").map(str::to_string),
            hidden: f.metadata.contains_key("MPropertySuppressField"),
            advanced: f.metadata.contains_key("MParticleAdvancedField"),
            sort_priority: f
                .metadata
                .get("MPropertySortPriority")
                .and_then(Json::as_i64),
            enum_members: enum_def.map(|e| {
                e.members
                    .iter()
                    .map(|m| EnumMemberInfo {
                        name: m.name.clone(),
                        value: m.value.clone(),
                        friendly_name: meta_str(&m.metadata, "MPropertyFriendlyName")
                            .map(str::to_string),
                    })
                    .collect()
            }),
            metadata: f.metadata.clone(),
        }
    }
}

fn want(ty: Ty<'_>) -> String {
    match ty {
        Ty::Any => "any value".into(),
        Ty::Bool => "true or false".into(),
        Ty::Int => "an integer".into(),
        Ty::Float => "a number".into(),
        Ty::Str => "a string".into(),
        Ty::Resource => "a resource path".into(),
        Ty::Floats(n) => format!("a list of {n} numbers"),
        Ty::Color => "a color [r, g, b] or [r, g, b, a]".into(),
        Ty::List(elem) => format!("a list of {elem}"),
        Ty::Ptr(name) | Ty::Named(name) => format!("a {name}"),
    }
}

fn list_of<'a, 't>(cur: &'a mut Value, ty: Ty<'t>) -> Result<(Ty<'t>, &'a mut Vec<Value>)> {
    let elem = match ty {
        Ty::List(elem) => parse_ty(elem),
        Ty::Floats(_) => Ty::Float,
        Ty::Color => Ty::Int,
        _ => bail!("[...] selects into a list, found {}", kind_name(cur)),
    };
    match cur {
        Value::Array(items) => Ok((elem, items)),
        other => bail!("expected a list, found {}", kind_name(other)),
    }
}

/// Count findings by kind, for summaries.
#[must_use]
pub fn count_by_kind(findings: &[Finding]) -> BTreeMap<FindingKind, usize> {
    let mut counts = BTreeMap::new();
    for f in findings {
        *counts.entry(f.kind).or_default() += 1;
    }
    counts
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn schema() -> (tempfile::TempDir, Schema) {
        let dir = tempfile::tempdir().unwrap();
        let module = json!({
            "build": "test",
            "classes": {
                "CRoot": {"fields": [
                    {"name": "m_flScale", "type": "float32",
                     "metadata": {"MPropertyFriendlyName": "scale"}, "default": 1.0},
                    {"name": "m_Ops", "type": "CUtlVector< COp* >"},
                    {"name": "m_Color", "type": "Color"},
                    {"name": "m_nMode", "type": "Mode_t"},
                    {"name": "m_Input", "type": "CPerParticleFloatInput"},
                    {"name": "m_nField", "type": "ParticleAttributeIndex_t"},
                    {"name": "m_hMaterial", "type": "CStrongHandle< InfoForResourceTypeIMaterial2 >"}
                ]},
                "COp": {"fields": [
                    {"name": "m_bEnabled", "type": "bool"},
                    {"name": "m_flOpStart", "type": "float32",
                     "metadata": {"MPropertyStartGroup": "+Timing"}}
                ]},
                "COpFade": {"parents": ["COp"], "fields": [
                    {"name": "m_flEndAlpha", "type": "float32",
                     "metadata": {"MPropertySuppressExpr": "m_bEnabled == false"}}
                ]},
                "COpMove": {"parents": ["COp"], "fields": [
                    {"name": "m_vecDir", "type": "Vector"}
                ]},
                "CParticleFloatInput": {"fields": [
                    {"name": "m_flLiteralValue", "type": "float32"}
                ]},
                "CPerParticleFloatInput": {"parents": ["CParticleFloatInput"]},
                "ParticleAttributeIndex_t": {"metadata": {"MIsBoxedIntegerType": true},
                    "fields": [{"name": "m_Value", "type": "int32"}]}
            },
            "enums": {"Mode_t": {"members": [
                {"name": "MODE_A", "value": 0},
                {"name": "MODE_B", "value": 1,
                 "metadata": {"MPropertyFriendlyName": "Mode B"}}
            ]}}
        });
        std::fs::write(dir.path().join("test.json"), module.to_string()).unwrap();
        std::fs::write(dir.path().join("index.json"), "{}").unwrap();
        let schema = Schema::load(dir.path()).unwrap();
        (dir, schema)
    }

    fn tree() -> Value {
        value_from_json(json!({
            "_class": "CRoot",
            "m_flScale": 2.0,
            "m_Color": [255, 128, 0, 255],
            "m_nMode": "MODE_B",
            "m_Input": 2.5,
            "m_nField": 3,
            "m_hMaterial": "materials/x.vmat",
            "m_Ops": [
                {"_class": "COpFade", "m_bEnabled": true},
                {"_class": "COpMove", "m_vecDir": [0.0, 0.0, 1.0]},
                {"_class": "COpMove", "m_vecDir": [1.0, 0.0, 0.0], "m_flOpStart": 0.5}
            ]
        }))
    }

    fn kinds(findings: &[Finding]) -> Vec<(String, FindingKind)> {
        findings.iter().map(|f| (f.path.clone(), f.kind)).collect()
    }

    #[test]
    fn valid_tree_has_no_findings() {
        let (_dir, s) = schema();
        assert_eq!(s.validate(&tree()), vec![]);
        assert_eq!(s.build(), Some("test"));
    }

    #[test]
    fn reports_unknown_class_field_and_mismatches_at_stable_paths() {
        let (_dir, s) = schema();
        let root = value_from_json(json!({
            "_class": "CRoot",
            "m_flScale": "big",
            "m_nMode": "MODE_C",
            "m_Input": {"m_flLiteralValue": 1, "m_bogus": 1},
            "m_Ops": [
                {"_class": "COpNope"},
                {"_class": "COpFade", "m_nBogus": 1, "m_bEnabled": 1},
                {"_class": "CRoot"}
            ]
        }));
        assert_eq!(
            kinds(&s.validate(&root)),
            vec![
                ("m_flScale".into(), FindingKind::TypeMismatch),
                ("m_nMode".into(), FindingKind::UnknownEnumValue),
                ("m_Input.m_bogus".into(), FindingKind::UnknownField),
                ("m_Ops[COpNope]".into(), FindingKind::UnknownClass),
                ("m_Ops[COpFade].m_nBogus".into(), FindingKind::UnknownField),
                (
                    "m_Ops[COpFade].m_bEnabled".into(),
                    FindingKind::TypeMismatch
                ),
                ("m_Ops[CRoot]".into(), FindingKind::ClassMismatch),
            ]
        );
    }

    #[test]
    fn enums_take_names_values_and_numeric_strings() {
        let (_dir, s) = schema();
        for mode in [json!("MODE_A"), json!(1), json!("1")] {
            let root = value_from_json(json!({"_class": "CRoot", "m_nMode": mode}));
            assert_eq!(s.validate(&root), vec![], "{mode}");
        }
    }

    #[test]
    fn inherited_fields_validate_and_describe() {
        let (_dir, s) = schema();
        let root = value_from_json(json!({
            "_class": "CRoot",
            "m_Ops": [{"_class": "COpFade", "m_bEnabled": false, "m_flOpStart": 1, "m_flEndAlpha": 0.2}]
        }));
        assert_eq!(s.validate(&root), vec![]);
        assert!(s.is_a("COpFade", "COp"));
        assert_eq!(s.subclasses("COp"), vec!["COpFade", "COpMove"]);

        let info = s.describe("COpFade").unwrap();
        assert_eq!(info.ancestors, vec!["COp"]);
        let names: Vec<_> = info.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["m_bEnabled", "m_flOpStart", "m_flEndAlpha"]);
        assert_eq!(info.fields[1].group.as_deref(), Some("Timing"));
        assert_eq!(info.fields[1].declared_in, "COp");
        assert_eq!(
            info.fields[2].hide_if.as_deref(),
            Some("m_bEnabled == false")
        );
        assert_eq!(info.fields[2].group, None);

        let root = s.describe("CRoot").unwrap();
        let scale = &root.fields[0];
        assert_eq!(
            (scale.kind, scale.default.clone()),
            ("float", Some(json!(1.0)))
        );
        assert_eq!(scale.friendly_name.as_deref(), Some("scale"));
        let kinds: Vec<_> = root.fields.iter().map(|f| f.kind).collect();
        assert_eq!(
            kinds,
            vec![
                "float",
                "list",
                "color",
                "enum",
                "float-input",
                "int",
                "resource"
            ]
        );
        let members = root.fields[3].enum_members.as_ref().unwrap();
        assert_eq!(members[1].friendly_name.as_deref(), Some("Mode B"));
        assert!(s.describe("CNope").is_none());
    }

    #[test]
    fn supplement_covers_types_the_dumps_lack() {
        let (_dir, s) = schema();
        assert!(s.has_class("CPiecewiseCurve"));
        let curve = value_from_json(json!({
            "m_spline": [{"x": 0.0, "y": 0.0, "m_flSlopeIncoming": 1.0, "m_flSlopeOutgoing": 1.0}],
            "m_tangents": [{"m_nIncomingTangent": "CURVE_TANGENT_SPLINE", "m_nOutgoingTangent": "CURVE_TANGENT_SPLINE"}],
            "m_vDomainMins": [0.0, 0.0],
            "m_vDomainMaxs": [1.0, 1.0]
        }));
        assert_eq!(s.validate_as(&curve, "CPiecewiseCurve"), vec![]);
        let gradient =
            value_from_json(json!({"m_Stops": [{"m_flPosition": 0.5, "m_Color": [255, 0, 0]}]}));
        assert_eq!(s.validate_as(&gradient, "CColorGradient"), vec![]);
    }

    #[test]
    fn paths_parse_and_print() {
        let sels = parse_path("m_Ops[COpMove#1].m_vecDir[2]").unwrap();
        assert_eq!(
            sels,
            vec![
                Sel::Field("m_Ops".into()),
                Sel::Class("COpMove".into(), Some(1)),
                Sel::Field("m_vecDir".into()),
                Sel::Index(2),
            ]
        );
        assert_eq!(format_path(&sels), "m_Ops[COpMove#1].m_vecDir[2]");
        assert!(parse_path("").is_err());
        assert!(parse_path("m_Ops[").is_err());
        assert!(parse_path("m_Ops[COpMove#x]").is_err());
    }

    #[test]
    fn set_edits_with_stable_paths_and_round_trips_as_a_line() {
        let (_dir, s) = schema();
        let mut root = tree();

        let added = s
            .set(&mut root, "m_Ops[COpFade].m_flEndAlpha", &json!(0.5))
            .unwrap();
        assert_eq!(added.path, "m_Ops[COpFade].m_flEndAlpha");
        assert_eq!((added.old, added.new), (None, json!(0.5)));

        let changed = s
            .set(&mut root, "m_Ops[0].m_flEndAlpha", &json!(1))
            .unwrap();
        assert_eq!(changed.path, "m_Ops[COpFade].m_flEndAlpha");
        assert_eq!(
            (changed.old.clone(), changed.new.clone()),
            (Some(json!(0.5)), json!(1.0))
        );

        let line = serde_json::to_string(&changed).unwrap();
        assert_eq!(serde_json::from_str::<Change>(&line).unwrap(), changed);

        let component = s
            .set(&mut root, "m_Ops[COpMove#1].m_vecDir[2]", &json!(3))
            .unwrap();
        assert_eq!(component.path, "m_Ops[COpMove#1].m_vecDir[2]");
        assert_eq!(component.new, json!(3.0));

        let mode = s.set(&mut root, "m_nMode", &json!("MODE_A")).unwrap();
        assert_eq!(mode.old, Some(json!("MODE_B")));
        let input = s.set(&mut root, "m_Input", &json!(7)).unwrap();
        assert_eq!(input.new, json!(7.0));
        let op = s
            .set(
                &mut root,
                "m_Ops[COpMove#0]",
                &json!({"_class": "COpMove", "m_vecDir": [0, 1, 0]}),
            )
            .unwrap();
        assert_eq!(op.path, "m_Ops[COpMove#0]");
        assert_eq!(s.validate(&root), vec![]);
    }

    #[test]
    fn set_rejects_without_changing_anything() {
        let (_dir, s) = schema();
        let mut root = tree();
        let before = root.clone();
        let rejected = [
            ("m_flScale", json!("big")),
            ("m_nMode", json!("MODE_C")),
            ("m_Ops[COpFade].m_nBogus", json!(1)),
            ("m_Ops[COpMove].m_vecDir", json!([0, 0, 1])),
            ("m_Ops[COpMove#5].m_vecDir", json!([0, 0, 1])),
            ("m_Ops[9].m_bEnabled", json!(true)),
            ("m_Ops[COpMove#0].m_vecDir", json!([0, 1])),
            (
                "m_Ops[COpFade]",
                json!({"_class": "COpFade", "m_nBogus": 1}),
            ),
            ("m_Color[0].x", json!(1)),
            ("m_Input.m_flLiteralValue", json!(1)),
        ];
        for (path, value) in rejected {
            assert!(s.set(&mut root, path, &value).is_err(), "{path} = {value}");
            assert_eq!(root, before, "{path} changed the tree");
        }
    }
}
