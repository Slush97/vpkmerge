//! Recipes: a mod kept as the edits that made it, so it replays onto a new game
//! build instead of shipping stale copies of Valve's files.
//!
//! A recipe is JSON Lines of [`Step`]s. `source` decompiles a game entry into a
//! content tree; `set` changes one schema-checked value in a source file and
//! records the value it replaced, so a replay notices when the game changed that
//! value since ([`Drift`]). Replaying several recipes in order merges them: a
//! file is decompiled once, later edits land on top of earlier ones, and a value
//! two recipes set goes to the later one ([`Override`]).

use std::collections::HashMap;
use std::fs;
use std::io::Write as _;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

use crate::schema::{Change, Schema};

/// One recorded edit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Step {
    /// Decompile `entry` from the game pak into `file` under the content root.
    Source { entry: String, file: String },
    /// Set the value at `path` (class form, see [`Schema::set`]) in `file`.
    /// `old` is the value it replaced when recorded, absent when the field was
    /// added.
    Set {
        file: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        old: Option<Json>,
        new: Json,
    },
}

/// A `set` whose recorded `old` differs from what the replayed source holds:
/// the game changed that value since the recipe was written.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Drift {
    pub file: String,
    pub path: String,
    pub recorded: Option<Json>,
    pub found: Option<Json>,
}

/// A value two recipes set. Recipes are numbered by replay order; `by` won.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Override {
    pub file: String,
    pub path: String,
    pub recipe: usize,
    pub by: usize,
}

#[derive(Debug, Default, Serialize)]
pub struct Replay {
    pub sources: usize,
    pub sets: usize,
    pub drift: Vec<Drift>,
    pub overrides: Vec<Override>,
}

/// Apply one schema-checked edit to KV3 text. Every node the edit leaves alone
/// keeps its wire shape and value flags.
pub fn set_in_text(
    schema: &Schema,
    text: &str,
    path: &str,
    value: &Json,
) -> Result<(String, Change)> {
    let parsed = morphic::kv3::text::parse(text)?;
    let mut tree = parsed.root.to_value();
    let change = schema.set(&mut tree, path, value)?;
    let root = morphic::kv3::node_like(&tree, &parsed.root);
    let out = morphic::kv3::text::write(&root, parsed.format, &parsed.format_name);
    Ok((out, change))
}

/// The source file `root/file` as JSON (classes, fields and values), for
/// editors that render it.
pub fn show(root: &Path, file: &str) -> Result<Json> {
    let full = root.join(file);
    let text = fs::read_to_string(&full).with_context(|| format!("reading {}", full.display()))?;
    let parsed = morphic::kv3::text::parse(&text)?;
    Ok(crate::soundevents::value_to_json(&parsed.root.to_value()))
}

/// The source path a compiled entry decompiles to: the entry without `_c`.
#[must_use]
pub fn source_path(entry: &str) -> &str {
    entry.strip_suffix("_c").unwrap_or(entry)
}

/// Read a recipe. Blank lines are skipped.
pub fn read(path: &Path) -> Result<Vec<Step>> {
    let text = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, line)| {
            serde_json::from_str(line).with_context(|| format!("{} line {}", path.display(), i + 1))
        })
        .collect()
}

/// Append one step to a recipe, creating the file if needed.
pub fn append(path: &Path, step: &Step) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    writeln!(f, "{}", serde_json::to_string(step)?)
        .with_context(|| format!("writing {}", path.display()))
}

/// Decompile `entry` from `vpk` into `root/file`.
pub fn source(vpk: &Path, entry: &str, root: &Path, file: &str) -> Result<Step> {
    let bytes = crate::read_vpk_entry(vpk, entry)?;
    let text = crate::decompile(&bytes, crate::format_name_for(entry))
        .with_context(|| format!("decompiling {entry}"))?;
    write_file(&root.join(file), &text)?;
    Ok(Step::Source {
        entry: entry.to_owned(),
        file: file.to_owned(),
    })
}

/// Set one value in `root/file`, written back in place.
pub fn set(
    schema: &Schema,
    root: &Path,
    file: &str,
    path: &str,
    value: &Json,
) -> Result<(Step, Change)> {
    let full = root.join(file);
    let text = fs::read_to_string(&full).with_context(|| format!("reading {}", full.display()))?;
    let (out, change) =
        set_in_text(schema, &text, path, value).with_context(|| format!("editing {file}"))?;
    write_file(&full, &out)?;
    let step = Step::Set {
        file: file.to_owned(),
        path: change.path.clone(),
        old: change.old.clone(),
        new: change.new.clone(),
    };
    Ok((step, change))
}

/// Replay `recipes` in order into `root`, decompiling sources from `vpk`.
pub fn replay(schema: &Schema, recipes: &[Vec<Step>], vpk: &Path, root: &Path) -> Result<Replay> {
    let mut out = Replay::default();
    let mut sourced: HashMap<&str, &str> = HashMap::new();
    let mut set_by: HashMap<(String, String), usize> = HashMap::new();
    for (r, steps) in recipes.iter().enumerate() {
        for step in steps {
            match step {
                Step::Source { entry, file } => match sourced.get(file.as_str()) {
                    Some(prev) if prev == entry => {}
                    Some(prev) => {
                        bail!("recipe {r} sources {file} from {entry}, an earlier one from {prev}")
                    }
                    None => {
                        source(vpk, entry, root, file)?;
                        sourced.insert(file, entry);
                        out.sources += 1;
                    }
                },
                Step::Set {
                    file,
                    path,
                    old,
                    new,
                } => {
                    let (_, change) = set(schema, root, file, path, new)?;
                    match set_by.insert((file.clone(), change.path.clone()), r) {
                        Some(earlier) if earlier != r => out.overrides.push(Override {
                            file: file.clone(),
                            path: change.path,
                            recipe: earlier,
                            by: r,
                        }),
                        None if change.old != *old => out.drift.push(Drift {
                            file: file.clone(),
                            path: change.path,
                            recorded: old.clone(),
                            found: change.old,
                        }),
                        Some(_) | None => {}
                    }
                    out.sets += 1;
                }
            }
        }
    }
    Ok(out)
}

/// Write via a sibling temp file and a rename, so a watching engine never reads
/// a half-written source.
fn write_file(path: &Path, text: &str) -> Result<()> {
    let dir = path.parent().context("source path has no parent")?;
    fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let name = path.file_name().context("source path has no file name")?;
    let tmp = dir.join(format!(".{}.tmp", name.to_string_lossy()));
    fs::write(&tmp, text).with_context(|| format!("writing {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SOURCE: &str = "<!-- kv3 encoding:text:version{e21c7f3c-8a33-41c5-9977-a76d3a32aa0d} format:vpcf:version{dd571be4-586e-4f41-8b2d-5bbc969e1c53} -->
{
\t_class = \"CRoot\"
\tm_flScale = 1.0
\tm_hMaterial = resource:\"materials/x.vmat\"
\tm_Ops =
\t[
\t\t{
\t\t\t_class = \"COpFade\"
\t\t\tm_flEndAlpha = 0.5
\t\t},
\t]
}
";

    fn schema() -> (tempfile::TempDir, Schema) {
        let dir = tempfile::tempdir().unwrap();
        let module = json!({
            "build": "test",
            "classes": {
                "CRoot": {"fields": [
                    {"name": "m_flScale", "type": "float32"},
                    {"name": "m_hMaterial", "type": "CStrongHandle< InfoForResourceTypeIMaterial2 >"},
                    {"name": "m_Ops", "type": "CUtlVector< COp* >"}
                ]},
                "COp": {"fields": [{"name": "m_bEnabled", "type": "bool"}]},
                "COpFade": {"parents": ["COp"], "fields": [
                    {"name": "m_flEndAlpha", "type": "float32"}
                ]}
            },
            "enums": {}
        });
        fs::write(dir.path().join("test.json"), module.to_string()).unwrap();
        fs::write(dir.path().join("index.json"), "{}").unwrap();
        let schema = Schema::load(dir.path()).unwrap();
        (dir, schema)
    }

    #[test]
    fn edit_keeps_untouched_flags() {
        let (_dir, schema) = schema();
        let (out, change) =
            set_in_text(&schema, SOURCE, "m_Ops[COpFade].m_flEndAlpha", &json!(0.25)).unwrap();
        assert!(out.contains("m_flEndAlpha = 0.25"), "{out}");
        assert!(out.contains("resource:\"materials/x.vmat\""), "{out}");
        assert_eq!(change.old, Some(json!(0.5)));
        assert_eq!(change.path, "m_Ops[COpFade].m_flEndAlpha");
        assert!(set_in_text(&schema, SOURCE, "m_Ops[COpFade].m_flEndAlpha", &json!("x")).is_err());
    }

    #[test]
    fn steps_round_trip_as_json_lines() {
        let dir = tempfile::tempdir().unwrap();
        let recipe = dir.path().join("r.jsonl");
        let steps = [
            Step::Source {
                entry: "particles/a.vpcf_c".into(),
                file: "particles/a.vpcf".into(),
            },
            Step::Set {
                file: "particles/a.vpcf".into(),
                path: "m_flScale".into(),
                old: None,
                new: json!(2.0),
            },
        ];
        for s in &steps {
            append(&recipe, s).unwrap();
        }
        assert_eq!(read(&recipe).unwrap(), steps);
    }

    #[test]
    fn replay_merges_and_reports_drift_and_overrides() {
        let (_dir, schema) = schema();
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("a.vpcf"), SOURCE).unwrap();
        let set = |path: &str, old: f64, new: f64| Step::Set {
            file: "a.vpcf".into(),
            path: path.into(),
            old: Some(json!(old)),
            new: json!(new),
        };
        let recipes = vec![
            vec![set("m_flScale", 1.0, 2.0)],
            vec![
                set("m_flScale", 1.0, 3.0),
                set("m_Ops[COpFade].m_flEndAlpha", 0.9, 0.1),
            ],
        ];
        let out = replay(&schema, &recipes, Path::new("unused"), root.path()).unwrap();
        assert_eq!(out.sets, 3);
        assert_eq!(
            out.overrides,
            [Override {
                file: "a.vpcf".into(),
                path: "m_flScale".into(),
                recipe: 0,
                by: 1,
            }]
        );
        assert_eq!(out.drift.len(), 1);
        assert_eq!(out.drift[0].recorded, Some(json!(0.9)));
        assert_eq!(out.drift[0].found, Some(json!(0.5)));
        let text = fs::read_to_string(root.path().join("a.vpcf")).unwrap();
        assert!(text.contains("m_flScale = 3.0"), "{text}");
    }
}
