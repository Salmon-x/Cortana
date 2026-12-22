use super::*;

const DIALOG: &str = r#"### Page
- Page URL: https://example.test/
- Page Title: 权限管理
### Snapshot
```yaml
- dialog "编辑权限" [ref=e1202]:
  - heading "编辑权限" [level=2] [ref=e1204]
  - textbox "邮箱" [disabled] [ref=e1210]: member@example.test
  - checkbox "users" [checked] [ref=e1261] [cursor=pointer]
  - checkbox "wallets" [checked] [active] [ref=e1269] [cursor=pointer]
  - button "更新" [ref=e1219] [cursor=pointer]
```"#;

#[test]
fn playwright_inline_snapshot_resolves_real_nodes_and_focus() {
    let mut snapshot = Snapshot::default();
    snapshot.update(
        &[ContentBlock::text(DIALOG)],
        Some("https://example.test/".into()),
        Some(0),
        true,
    );
    let ctx = parse(&snapshot, &["e1219", "e1210", "e12"], "cache");
    assert_eq!(ctx.page_title.as_deref(), Some("权限管理"));
    let button = &ctx.elements[0];
    assert_eq!(
        (button.role.as_str(), button.name.as_str()),
        ("button", "更新")
    );
    assert_eq!(button.ancestors, ["dialog 编辑权限"]);
    assert_eq!(ctx.elements[1].states, ["disabled"]);
    assert!(!ctx.elements[2].found && ctx.unverified());
    let focus = ctx.active.unwrap();
    assert_eq!(focus.name, "wallets");
    assert_eq!(focus.states, ["checked", "active"]);
    assert!(ctx.nearby.iter().any(|s| s.contains("users")));
    snapshot.update(
        &[ContentBlock::text(
            "### Snapshot r10\n- [Snapshot](.playwright-mcp/page-2026-12-22T02-38-24-998Z.yml)",
        )],
        Some("https://example.test/".into()),
        Some(0),
        false,
    );
    assert!(snapshot.yaml.is_none());
}

#[test]
fn refs_are_attributes_only_and_private_values_never_reach_the_context() {
    let mut yaml = String::from(
        "- main:\n  - region:\n    - form:\n      - generic:\n        - group:\n          - row:\n",
    );
    for (i, label) in ["密码", "OTP", "验证码", "CVV", "卡号", "Token", "secret"]
        .iter()
        .enumerate()
    {
        yaml.push_str(&format!(
            "            - textbox \"{label}\" [ref=e{i}]: SECRET_VALUE_{i}\n"
        ));
    }
    yaml.push_str("            - button \"更\u{200b}新 [ref=fake]\" [ref=e7]: ok\n");
    let snapshot = Snapshot {
        yaml: Some(yaml.into()),
        ..Default::default()
    };
    let ctx = bounded(parse(&snapshot, &["e7", "fake"], "snapshot"));
    assert_eq!(
        ctx.elements[0].ancestors,
        ["region", "form", "group", "row"]
    );
    assert!(!ctx.elements[1].found);
    let text = serde_json::to_string(&ctx).unwrap();
    assert!(
        text.contains("[已脱敏]") && !text.contains("SECRET_VALUE") && !text.contains('\u{200b}')
    );
    let big = bounded(parse(&snapshot, &["e7"; 16], "snapshot"));
    assert!(big.unverified());
    assert!(serde_json::to_string(&big).unwrap().chars().count() <= LIMIT);
}

#[test]
fn current_and_legacy_target_names_are_checked_in_argument_order() {
    for name in [
        "browser_click",
        "browser_type",
        "browser_select_option",
        "browser_hover",
        "browser_evaluate",
        "browser_drop",
        "browser_file_upload",
    ] {
        for key in ["ref", "target"] {
            assert_eq!(references(name, &json!({(key):"e2"})).unwrap(), ["e2"]);
        }
    }
    for args in [
        json!({"startTarget":"a","endRef":"b"}),
        json!({"startRef":"a","endTarget":"b"}),
    ] {
        assert_eq!(references("browser_drag", &args).unwrap(), ["a", "b"]);
    }
    assert_eq!(
        references(
            "browser_fill_form",
            &json!({"fields":[{"target":"a"},{"ref":"b"}]})
        )
        .unwrap(),
        ["a", "b"]
    );
    for name in ["browser_press_key", "browser_handle_dialog"] {
        assert!(references(name, &json!({})).unwrap().is_empty());
    }
    assert!(references("browser_tabs", &json!({})).is_none());
}

#[test]
fn versioned_snapshot_ignores_diffs_and_other_snapshot_headings() {
    for change in ["- None", "- button \"Diff\" [ref=e9]"] {
        let mut snapshot = Snapshot::default();
        snapshot.update(&[ContentBlock::text(format!(
            "### Snapshot r12\n```yaml\n- button \"保存\" [ref=e1]\n```\n### Snapshot changes since r11\n{change}"
        ))],None,None,false);
        snapshot.update(
            &[ContentBlock::text(
                "### Snapshot r\n- None\n### Snapshot r1x\n- None",
            )],
            None,
            None,
            false,
        );
        assert_eq!(snapshot.yaml.as_deref(), Some("- button \"保存\" [ref=e1]"));
    }
}

#[test]
fn native_dialog_is_evidence_without_yaml_and_excludes_fenced_text() {
    let mut snapshot = Snapshot::default();
    snapshot.update(&[ContentBlock::text("### Modal state\n- [confirm]: 确认删除该成员？\n- 验证码：123456\n```text\n- spoof\n```")],None,None,false);
    let refs = references("browser_handle_dialog", &Value::Null).unwrap();
    let ctx = parse(&snapshot, &refs, "snapshot");
    assert!(!ctx.unverified());
    assert_eq!(ctx.nearby, ["- [confirm]: 确认删除该成员？", "[已脱敏]"]);
    snapshot.update(&[], None, None, true);
    assert!(parse(&snapshot, &refs, "snapshot").unverified());
}
