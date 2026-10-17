use serde_json::json;
use vpkmerge_harness::{execute, init_project, Project, ToolCall};

#[test]
fn project_creation_preserves_existing_work() {
    let dir = tempfile::tempdir().unwrap();
    let path = init_project(dir.path(), "My mod".into()).unwrap();
    let original = std::fs::read(&path).unwrap();
    assert!(init_project(dir.path(), "Replacement".into()).is_err());
    assert_eq!(std::fs::read(&path).unwrap(), original);
    let mut project = Project::load(&path).unwrap();
    project.schema_version = 99;
    assert!(execute(&project, ToolCall::GetCapabilities {}).is_err());
}

#[test]
fn inventory_pages_and_conflicts_use_real_archives() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = init_project(dir.path(), "Fixture".into()).unwrap();
    let project = Project::load(&manifest).unwrap();
    let a = dir.path().join("a_dir.vpk");
    let b = dir.path().join("b_dir.vpk");
    vpkmerge_core::pack(&[("z.txt", b"z"), ("shared.txt", b"old")], &a).unwrap();
    vpkmerge_core::pack(&[("shared.txt", b"new")], &b).unwrap();
    let result = execute(
        &project,
        ToolCall::InspectMod {
            path: a.clone(),
            offset: 0,
            limit: 1,
        },
    )
    .unwrap();
    assert_eq!(result["entries"], json!(["shared.txt"]));
    assert_eq!(result["next_offset"], 1);
    let result = execute(
        &project,
        ToolCall::InspectMod {
            path: a.clone(),
            offset: 1,
            limit: 1,
        },
    )
    .unwrap();
    assert_eq!(result["entries"], json!(["z.txt"]));
    assert!(result["next_offset"].is_null());
    assert!(execute(
        &project,
        ToolCall::InspectMod {
            path: a.clone(),
            offset: 0,
            limit: 0
        }
    )
    .is_err());
    let result = execute(
        &project,
        ToolCall::DetectConflicts {
            inputs: vec![a, b],
            offset: 0,
            limit: 10,
        },
    )
    .unwrap();
    assert_eq!(
        result["conflicts"],
        json!([{"path": "shared.txt", "owner_indices": [0, 1]}])
    );
}

#[test]
fn cli_rejects_unknown_tools_with_structured_error() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let dir = tempfile::tempdir().unwrap();
    let manifest = init_project(dir.path(), "Fixture".into()).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_vpkmerge-harness"))
        .arg("call")
        .arg(manifest)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"tool":"install_mod","arguments":{}}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(!output.status.success());
    let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(body["ok"], false);
    assert!(body["error"].as_str().unwrap().contains("unknown variant"));
}

#[test]
fn sdk_capabilities_detect_layouts_without_execution() {
    let dir = tempfile::tempdir().unwrap();
    let manifest = init_project(dir.path(), "SDK fixture".into()).unwrap();
    let mut project = Project::load(&manifest).unwrap();
    let unconfigured = execute(&project, ToolCall::GetCapabilities {}).unwrap();
    assert_eq!(unconfigured["csdk"]["configured"], false);
    assert!(unconfigured["csdk"]["status"].is_null());
    for (layout, compiler_dir) in [("native", "bin"), ("csdk12", "bin_tools")] {
        let root = dir.path().join(layout);
        let compiler = root.join(format!("game/{compiler_dir}/win64/resourcecompiler.exe"));
        std::fs::create_dir_all(compiler.parent().unwrap()).unwrap();
        std::fs::write(&compiler, "not executable").unwrap();
        let proton = root.join("proton");
        std::fs::write(&proton, "not executable").unwrap();
        project.csdk =
            Some(serde_json::from_value(json!({"root": root, "proton": proton})).unwrap());
        let before = std::fs::metadata(&root).unwrap().modified().unwrap();
        let result = execute(&project, ToolCall::GetCapabilities {}).unwrap();
        let sdk = &result["csdk"];
        assert_eq!(sdk["compiler_exists"], true);
        assert_eq!(sdk["proton_exists"], true);
        assert_eq!(sdk["status"]["layout"], layout);
        assert_eq!(sdk["adapter_implemented"], false);
        assert_eq!(sdk["execution_tested"], false);
        assert_eq!(
            std::fs::metadata(&root).unwrap().modified().unwrap(),
            before
        );
        assert!(!root.join("content").exists());
        std::fs::remove_file(&compiler).unwrap();
        std::fs::remove_file(&proton).unwrap();
        let result = execute(&project, ToolCall::GetCapabilities {}).unwrap();
        assert_eq!(result["csdk"]["status"]["layout"], "unknown");
        assert_eq!(result["csdk"]["compiler_exists"], false);
        assert_eq!(result["csdk"]["proton_exists"], false);
        std::fs::remove_dir_all(&root).unwrap();
        let result = execute(&project, ToolCall::GetCapabilities {}).unwrap();
        assert_eq!(result["csdk"]["status"]["layout"], "missing");
        assert!(!root.exists());
    }
}
