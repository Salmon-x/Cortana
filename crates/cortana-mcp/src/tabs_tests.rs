use super::*;

const A: &str = "https://a.test/";
const B: &str = "https://b.test/";
const C: &str = "https://c.test/";
const D: &str = "https://d.test/";
const E: &str = "https://e.test/";

fn report(block: &str, title: &str) -> Option<Vec<(String, bool)>> {
    let blocks = [ContentBlock::text(block)];
    Some(
        parse(&section(&blocks, title)?)?
            .into_iter()
            .map(|tab| (tab.url.to_owned(), tab.current))
            .collect(),
    )
}

#[test]
fn parses_last_tab_section_and_uses_the_actual_link_url() {
    let tabs = report(
        "\
### Open tabs
- 0: [old](https://old.test)
### Result
- 0: [other](https://other.test)
### Open tabs

- 0: (current) [a[title](part) ](https://evil.test)](https://example.test/wiki/Foo_(bar)) [crashed] [isolatedContext: work]
- 1: [data](data:text/plain,hello](no-scheme))
- 2: [empty]()
- 3: [extension](x-test+.1://host/path)

### Page
- Page URL: https://example.test/wiki/Foo_(bar)",
        "Open tabs",
    )
    .unwrap();
    assert_eq!(
        tabs.iter()
            .map(|(url, current)| (url.as_str(), *current))
            .collect::<Vec<_>>(),
        [
            ("https://example.test/wiki/Foo_(bar)", true),
            ("data:text/plain,hello](no-scheme)", false),
            ("", false),
            ("x-test+.1://host/path", false),
        ]
    );
}

#[test]
fn parses_empty_groups_and_rejects_partial_or_malformed_lists() {
    for text in [
        "No open tabs.",
        "No open tabs. Navigate to a URL to create one.",
    ] {
        assert_eq!(
            report(&format!("### Result\n{text}"), "Result"),
            Some(vec![])
        );
    }
    for lines in [
        "",
        "- 1: [skipped](about:blank)",
        "- 0: [valid](about:blank)\n- 2: [skipped](about:blank)",
        "- 0: [relative](/some/path)",
        "- 0: [bad](1http://example.test)",
        "- 0: [bad](é://example.test)",
        "- 0: [no closing parenthesis](https://example.test",
        "- 0: (current) [first](about:blank)\n- 1: (current) [second](about:blank)",
        "- 0: [valid](about:blank)\nunexpected text",
    ] {
        assert_eq!(
            report(&format!("### Open tabs\n{lines}"), "Open tabs"),
            None,
            "{lines}"
        );
    }
}

#[test]
fn tab_actions_use_the_reported_current_url_without_a_page_section() {
    let mut state = TabState::default();
    let mut previous_page = None;
    for (args, report, expected) in [
        (
            json!({"action":"list"}),
            format!("### Result\n- 0: (current) [owner]({A})"),
            A,
        ),
        (
            json!({"action":"new","url":B}),
            format!("### Open tabs\n- 0: [owner]({A})\n- 1: (current) [new]({B})"),
            B,
        ),
        (
            json!({"action":"select","index":0}),
            format!("### Result\n- 0: (current) [owner]({A})\n- 1: [new]({B})"),
            A,
        ),
        (
            json!({"action":"close"}),
            format!("### Result\n- 0: (current) [new]({B})"),
            B,
        ),
    ] {
        let result = CallToolResult::success(vec![ContentBlock::text(report)]);
        let (page, reported) = state.observe(
            BROWSER_TABS,
            Call::new(BROWSER_TABS, args.as_object().unwrap()),
            &result,
            Some("tape"),
            None,
            previous_page,
        );
        assert!(reported, "{args}");
        assert_eq!(page.as_deref(), Some(expected), "{args}");
        previous_page = page;
    }
}

#[test]
fn absent_current_url_preserves_the_page_only_when_no_switch_or_empty_report() {
    for (call, report, expected) in [
        (Call::List, "- 0: [tab](https://a.test/)", Some(A)),
        (Call::List, "- 0: (current) [tab]()", None),
        (
            Call::List,
            "- 0: (current) [tab](https://evil.test/#](https://a.test/)",
            None,
        ),
        (
            Call::List,
            "- 0: (current) [Fix [a](b)](https://b.test/)",
            Some(B),
        ),
        (Call::List, "No open tabs.", None),
        (Call::New, "- 0: (current) [tab]()", None),
        (
            Call::Select(Some(1)),
            "- 0: [tab](https://a.test/)\n- 1: [new](about:blank)",
            None,
        ),
        (
            Call::Close(CloseTarget::Current),
            "- 0: [new](https://b.test/)",
            None,
        ),
    ] {
        let mut state = TabState {
            current_index: Some(0),
            ..Default::default()
        };
        let result =
            CallToolResult::success(vec![ContentBlock::text(format!("### Result\n{report}"))]);
        let (page, reported) = state.observe(
            BROWSER_TABS,
            call,
            &result,
            Some("tape"),
            None,
            Some(A.into()),
        );
        assert!(reported, "{report}");
        assert_eq!(page.as_deref(), expected, "{report}");
    }
}

#[test]
fn rewriting_a_single_remaining_tab_preserves_the_rest_of_the_new_result() {
    let before = format!("- 0: []({BLANK})\n- 1: (current) [new]({A})");
    let after = format!("- 0: (current) [new]({A})");
    let note = "### Note\n```inline```";
    let code = "### Ran Playwright code\n```js\nawait page.goto('https://a.test/');\n```";
    let page = format!("### Page\n- Page URL: {A}\n- Page Title: New");
    let snapshot =
        format!("### Snapshot\n```yaml\n### Result\n- 0: [literal]({B})\n### End of example\n```");
    let image = ContentBlock::image("AA==", "image/png");
    let mut content = [
        ContentBlock::text(format!(
            "### Result\n{before}\n\n{note}\n\n{code}\n\n### Open tabs\n{before}\n\n{page}\n\n{snapshot}"
        )),
        image.clone(),
    ];
    let closed = [ContentBlock::text(format!("### Result\n\n{after}\n\n"))];
    assert!(rewrite_tab_sections(&mut content, &closed));
    assert_eq!(
        content,
        [
            ContentBlock::text(format!(
                "### Result\n{after}\n\n{note}\n\n{code}\n\n{page}\n\n{snapshot}"
            )),
            image,
        ]
    );
}

#[test]
fn rewriting_multiple_remaining_tabs_updates_both_sections() {
    let before = format!("- 0: []({BLANK})\n- 1: (current) [new]({A})\n- 2: [other]({B})");
    let after = format!("- 0: (current) [new]({A})\n- 1: [other]({B})");
    let mut content = [
        ContentBlock::text(format!("### Result\n{before}")),
        ContentBlock::text(format!(
            "### Open tabs\n{before}\n\n### Page\n- Page URL: {A}"
        )),
    ];
    let closed = [ContentBlock::text(format!("### Result\n{after}"))];
    assert!(rewrite_tab_sections(&mut content, &closed));
    assert_eq!(
        content,
        [
            ContentBlock::text(format!("### Result\n{after}")),
            ContentBlock::text(format!(
                "### Open tabs\n{after}\n\n### Page\n- Page URL: {A}"
            )),
        ]
    );
}

#[test]
fn rewriting_tabs_skips_unparseable_sections_and_close_errors() {
    let tabs = format!("- 0: []({BLANK})\n- 1: (current) [new]({A})");
    let original = [ContentBlock::text(format!(
        "### Result\n{tabs}\n\n### Open tabs\n{tabs}"
    ))];
    for reply in [
        "### Error\nTab not found",
        "### Result\nPartial list\n- 1: [](about:blank)",
    ] {
        let mut content = original.clone();
        assert!(!rewrite_tab_sections(
            &mut content,
            &[ContentBlock::text(reply)]
        ));
        assert_eq!(content, original);
    }

    let original = [ContentBlock::text(
        "### Result\nUnrelated Markdown\n\n### Open tabs\n- 1: [](about:blank)",
    )];
    let mut content = original.clone();
    let closed = [ContentBlock::text("### Result\nNo open tabs.")];
    assert!(!rewrite_tab_sections(&mut content, &closed));
    assert_eq!(content, original);

    let mut content = [ContentBlock::text(format!(
        "### Result\n{tabs}\n\n### Open tabs\n{tabs}\n\n"
    ))];
    assert!(rewrite_tab_sections(&mut content, &closed));
    assert_eq!(content, closed);
}

fn observed(state: &mut TabState, tool: &str, args: Value, error: bool, reply: &str) {
    let call = Call::new(tool, args.as_object().unwrap());
    let content = vec![ContentBlock::text(reply)];
    let result = if error {
        CallToolResult::error(content)
    } else {
        CallToolResult::success(content)
    };
    state.observe(tool, call, &result, Some("tape"), None, None);
}

fn owners(state: &TabState) -> Vec<Option<&str>> {
    state
        .tabs
        .as_ref()
        .unwrap()
        .iter()
        .map(|tab| tab.owner.as_deref())
        .collect()
}

#[test]
fn reusable_tabs_prefer_owner_then_current_then_lowest_index() {
    let mut state = TabState {
        tabs: Some(vec![
            tracked(A, None),
            tracked(A, Some("other")),
            tracked(A, Some("tape")),
            tracked(A, Some("tape")),
            tracked(A, None),
            tracked(BLANK, Some("tape")),
        ]),
        current_index: None,
        ..Default::default()
    };
    for (owner, current, expected) in [
        (Some("tape"), Some(3), 3),
        (Some("tape"), Some(4), 2),
        (Some("tape"), None, 2),
        (Some("other"), Some(3), 1),
        (Some("third"), Some(1), 0),
        (None, Some(4), 4),
        (None, Some(1), 0),
    ] {
        state.current_index = current;
        assert_eq!(state.reusable_tab(A, owner), Some(expected));
    }
    assert_eq!(state.reusable_tab(BLANK, Some("tape")), None);
    assert_eq!(state.reusable_tab("https://", Some("tape")), None);
}

#[test]
fn requested_url_stays_with_an_unchanged_redirected_page() {
    let mut state = TabState::default();
    let result = CallToolResult::success(vec![ContentBlock::text(format!(
        "### Page\n- Page URL: {B}"
    ))]);
    state.observe(
        BROWSER_TABS,
        Call::New,
        &result,
        Some("tape"),
        Some(A),
        None,
    );
    assert_eq!(state.reusable_tab(A, Some("tape")), Some(0));

    for (url, expected) in [(B, Some(0)), (C, None)] {
        observed(
            &mut state,
            "browser_snapshot",
            json!({}),
            false,
            &format!("### Page\n- Page URL: {url}"),
        );
        assert_eq!(state.reusable_tab(A, Some("tape")), expected);
        assert_eq!(owners(&state), [Some("tape")]);
    }
}

#[test]
fn failed_navigation_claims_a_startup_blank_even_with_no_page_report() {
    let mut startup = tracked(BLANK, Some("other"));
    startup.list_blank = true;
    for (blank, owner) in [
        (tracked(BLANK, None), "tape"),
        (startup, "tape"),
        (tracked(BLANK, Some("other")), "other"),
    ] {
        let mut state = TabState {
            tabs: Some(vec![blank]),
            current_index: Some(0),
            ..Default::default()
        };
        let result =
            CallToolResult::error(vec![ContentBlock::text("### Error\nNavigation failed")]);
        state.observe(
            BROWSER_NAVIGATE,
            Call::Navigate,
            &result,
            Some("tape"),
            Some(A),
            None,
        );
        let tab = &state.tabs.as_ref().unwrap()[0];
        assert_eq!(tab.owner.as_deref(), Some(owner));
        assert_eq!(tab.initial_requested_url, None);
        assert!(!tab.list_blank);
    }
}

#[test]
fn only_an_unknown_group_or_an_available_lone_blank_can_precede_a_prune() {
    for (tabs, expected) in [
        (None, true),
        (Some(vec![]), false),
        (Some(vec![tracked(BLANK, None)]), true),
        (Some(vec![tracked(BLANK, Some("tape"))]), true),
        (Some(vec![tracked(BLANK, Some("other"))]), false),
        (Some(vec![tracked(A, Some("tape"))]), false),
        (Some(vec![tracked(BLANK, None), tracked(A, None)]), false),
    ] {
        let state = TabState {
            tabs,
            current_index: Some(0),
            ..Default::default()
        };
        assert_eq!(state.can_prune_startup_blank(Some("tape")), expected);
        assert!(!state.can_prune_startup_blank(None));
    }
}

#[test]
fn pruning_requires_exactly_one_blank_before_the_new_owned_active_tab() {
    let blank = tracked(BLANK, None);
    let new = tracked(A, Some("tape"));
    for (tabs, current_index, expected) in [
        (None, Some(1), None),
        (Some(vec![new.clone()]), Some(0), None),
        (Some(vec![blank.clone(), new.clone()]), Some(1), Some(0)),
        (
            Some(vec![
                tracked(BLANK, Some("tape")),
                tracked(BLANK, Some("tape")),
            ]),
            Some(1),
            Some(0),
        ),
        (Some(vec![blank.clone(), new.clone()]), None, None),
        (Some(vec![blank.clone(), new.clone()]), Some(0), None),
        (Some(vec![tracked(B, None), new.clone()]), Some(1), None),
        (
            Some(vec![tracked(BLANK, Some("other")), new.clone()]),
            Some(1),
            None,
        ),
        (Some(vec![blank.clone(), tracked(A, None)]), Some(1), None),
        (
            Some(vec![blank.clone(), tracked(A, Some("other"))]),
            Some(1),
            None,
        ),
        (Some(vec![blank, new, tracked(B, None)]), Some(1), None),
    ] {
        let state = TabState {
            tabs,
            current_index,
            ..Default::default()
        };
        assert_eq!(state.startup_blank_to_close(Some("tape")), expected);
        assert_eq!(state.startup_blank_to_close(None), None);
    }
}

#[test]
fn new_select_and_close_track_the_correct_slots() {
    let mut state = TabState::default();
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"new"}),
        false,
        "### Result\n- 0: [owner](https://a.test/)\n- 1: (current) [new](about:blank)",
    );
    assert_eq!(owners(&state), [None, Some("tape")]);
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"new"}),
        false,
        "### Result\n- 0: [owner](https://a.test/)\n- 1: [old](about:blank)\n- 2: [new](about:blank)",
    );
    assert_eq!(owners(&state), [None, Some("tape"), Some("tape")]);

    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"select","index":0}),
        false,
        "### Result\n- 0: (current) [owner](https://a.test/)\n- 1: [old](about:blank)\n- 2: [new](about:blank)",
    );
    assert_eq!(state.current_index, Some(0));
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"close"}),
        false,
        "### Result\n- 0: (current) [old](about:blank)\n- 1: [new](https://b.test/)",
    );
    assert_eq!(owners(&state), [Some("tape"), Some("tape")]);
    assert_eq!(state.tabs.as_ref().unwrap()[1].url, B);
    observed(
        &mut state,
        "browser_close",
        json!({}),
        false,
        "### Result\nClosed",
    );
    assert_eq!(state.tabs, Some(vec![]));
    assert_eq!(state.current_index, None);
}

#[test]
fn an_error_can_report_a_new_tab_before_navigation_failed() {
    for (tabs, expected) in [(None, None), (Some(vec![]), Some("tape"))] {
        let mut state = TabState {
            tabs,
            current_index: None,
            ..Default::default()
        };
        observed(
            &mut state,
            BROWSER_TABS,
            json!({"action":"new","url":A}),
            true,
            "### Error\nFailed to navigate\n### Open tabs\n- 0: (current) [New](about:blank)",
        );
        assert_eq!(owners(&state), [expected]);
        assert_eq!(state.current_index, Some(0));
    }
}

#[test]
fn a_failed_new_call_cannot_claim_an_already_known_current_tab() {
    let mut state = TabState {
        tabs: Some(vec![tracked(A, None), tracked(B, Some("other"))]),
        current_index: Some(0),
        ..Default::default()
    };
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"new"}),
        true,
        "### Error\nFailed to open\n### Open tabs\n- 0: (current) [owner](https://a.test/)\n- 1: [other](https://b.test/)",
    );
    assert_eq!(owners(&state), [None, Some("other")]);
}

#[test]
fn list_claims_only_the_tab_created_by_ensure_tab() {
    for (previous, url, expected) in [
        (None, A, None),
        (None, BLANK, Some("tape")),
        (Some(vec![]), A, None),
        (Some(vec![tracked(BLANK, None)]), BLANK, None),
        (Some(vec![tracked(A, Some("tape"))]), B, None),
        (
            Some(vec![tracked(A, Some("tape")), tracked(B, Some("tape"))]),
            BLANK,
            Some("tape"),
        ),
        (
            Some(vec![tracked(A, Some("tape")), tracked(B, None)]),
            BLANK,
            None,
        ),
        (
            Some(vec![tracked(A, Some("tape")), tracked(B, Some("other"))]),
            BLANK,
            None,
        ),
    ] {
        let mut state = TabState {
            tabs: previous,
            current_index: None,
            ..Default::default()
        };
        observed(
            &mut state,
            BROWSER_TABS,
            json!({"action":"list"}),
            false,
            &format!("### Result\n- 0: (current) [tab]({url})"),
        );
        assert_eq!(owners(&state), [expected]);
    }
    let mut state = TabState::default();
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"list"}),
        true,
        "### Result\n- 0: (current) [invalid](about:blank)",
    );
    assert!(state.tabs.is_none());
}

#[test]
fn a_single_page_preserves_ownership_and_does_not_claim_an_inspected_tab() {
    let cases = [
        (None, None, "browser_snapshot", A, None),
        (None, None, "browser_snapshot", BLANK, Some("tape")),
        (None, None, "browser_navigate", A, Some("tape")),
        (Some(vec![]), None, "browser_click", A, Some("tape")),
        (
            Some(vec![tracked(B, Some("other"))]),
            Some(0),
            "browser_navigate",
            A,
            Some("other"),
        ),
    ];
    for (tabs, current_index, tool, url, expected) in cases {
        let mut state = TabState {
            tabs,
            current_index,
            ..Default::default()
        };
        observed(
            &mut state,
            tool,
            json!({}),
            false,
            &format!("### Page\n- Page URL: {url}"),
        );
        assert_eq!(
            state.tabs.as_deref(),
            Some([tracked(url, expected)].as_slice()),
            "{tool} {url}"
        );
        assert_eq!(state.current_index, Some(0));
    }
}

#[test]
fn navigation_claims_a_lone_unowned_blank_in_either_response_format() {
    for reply in [
        format!("### Open tabs\n- 0: (current) [navigated]({A})"),
        format!("### Page\n- Page URL: {A}"),
    ] {
        let mut state = TabState {
            tabs: Some(vec![tracked(BLANK, None)]),
            current_index: None,
            ..Default::default()
        };
        observed(
            &mut state,
            "browser_navigate",
            json!({"url":A}),
            false,
            &reply,
        );
        assert_eq!(state.tabs, Some(vec![tracked(A, Some("tape"))]));
        assert_eq!(state.current_index, Some(0));
    }
    let mut state = TabState::default();
    observed(
        &mut state,
        "browser_snapshot",
        json!({}),
        true,
        "### Page\n- Page URL: about:blank",
    );
    assert_eq!(owners(&state), [None]);
}

#[test]
fn a_list_spawned_blank_stops_being_prunable_after_leaving_about_blank() {
    let blank_list = "### Result\n- 0: (current) [tab](about:blank)";
    for (section, prefix) in [
        ("Open tabs", "- 0: (current) [tab]("),
        ("Page", "- Page URL: "),
    ] {
        let mut state = TabState::default();
        for _ in 0..2 {
            observed(
                &mut state,
                BROWSER_TABS,
                json!({"action":"list"}),
                false,
                blank_list,
            );
            assert!(state.can_prune_startup_blank(Some("other")));
        }
        for url in [A, BLANK] {
            let close = if section == "Open tabs" { ")" } else { "" };
            observed(
                &mut state,
                "browser_click",
                json!({}),
                false,
                &format!("### {section}\n{prefix}{url}{close}"),
            );
            assert_eq!(owners(&state), [Some("tape")]);
            assert!(!state.can_prune_startup_blank(Some("other")));
        }
    }
}

fn live(urls: &[&'static str]) -> Vec<TabInfo<'static>> {
    urls.iter()
        .map(|url| TabInfo {
            url,
            current: false,
            ambiguous_url: false,
        })
        .collect()
}

#[test]
fn exact_matches_maximize_cardinality_then_protect_owner_tabs_and_minimize_movement() {
    let prev = [
        tracked(A, Some("first")),
        tracked(A, None),
        tracked(B, Some("last")),
    ];
    assert_eq!(
        reconcile(&prev, &live(&[A, B]), None),
        [tracked(A, None), tracked(B, Some("last"))]
    );
    let prev = [
        tracked(A, Some("first")),
        tracked(A, Some("second")),
        tracked(B, Some("last")),
    ];
    assert_eq!(
        reconcile(&prev, &live(&[A, B]), None),
        [tracked(A, Some("first")), tracked(B, Some("last"))]
    );
    let prev = [
        tracked(A, Some("first")),
        tracked(B, None),
        tracked(C, Some("last")),
    ];
    assert_eq!(
        reconcile(&prev, &live(&[B, C, A]), None),
        [tracked(B, None), tracked(C, Some("last")), tracked(A, None)]
    );
}

#[test]
fn second_pass_uses_site_and_blank_matches_only_between_exact_neighbors() {
    let url = "https://www.b.test/route#new";
    let prev = [
        tracked(A, None),
        tracked(B, Some("tape")),
        tracked(C, Some("other")),
    ];
    assert_eq!(
        reconcile(&prev, &live(&[A, url, C]), None),
        [
            tracked(A, None),
            tracked(url, Some("tape")),
            tracked(C, Some("other"))
        ]
    );
    assert_eq!(
        reconcile(&prev, &live(&[A, C, url]), None),
        [
            tracked(A, None),
            tracked(C, Some("other")),
            tracked(url, None)
        ]
    );
    let prev = [tracked(A, None), tracked(BLANK, Some("tape"))];
    assert_eq!(
        reconcile(&prev, &live(&[A, B]), None),
        [tracked(A, None), tracked(B, Some("tape"))]
    );
    assert_eq!(reconcile(&prev, &live(&[B]), None), [tracked(B, None)]);
}

#[test]
fn active_tab_keeps_ownership_across_navigation_click_and_back_in_a_shared_group() {
    let mut state = TabState {
        tabs: Some(vec![tracked(A, None), tracked(B, Some("tape"))]),
        current_index: Some(1),
        ..Default::default()
    };
    for (tool, args, url) in [
        ("browser_navigate", json!({"url":C}), C),
        ("browser_click", json!({}), A),
        ("browser_navigate_back", json!({}), B),
    ] {
        observed(
            &mut state,
            tool,
            args,
            false,
            &format!("### Open tabs\n- 0: [owner]({A})\n- 1: (current) [mine]({url})"),
        );
        assert_eq!(
            state.tabs,
            Some(vec![tracked(A, None), tracked(url, Some("tape"))]),
            "{tool}"
        );
        assert_eq!(state.current_index, Some(1));
    }
}

#[test]
fn active_tab_between_exact_matches_keeps_ownership_after_a_tab_is_dragged_in() {
    let mut state = TabState {
        tabs: Some(vec![
            tracked(A, None),
            tracked(B, Some("tape")),
            tracked(C, Some("other")),
        ]),
        current_index: Some(1),
        ..Default::default()
    };
    observed(
        &mut state,
        "browser_click",
        json!({}),
        false,
        &format!(
            "### Open tabs\n- 0: [dragged]({D})\n- 1: [owner]({A})\n- 2: (current) [mine]({E})\n- 3: [other]({C})"
        ),
    );
    assert_eq!(owners(&state), [None, None, Some("tape"), Some("other")]);
    assert_eq!(state.current_index, Some(2));
}

#[test]
fn active_matching_respects_exact_matches_ambiguity_and_removed_tabs() {
    let prev = [
        tracked(A, None),
        tracked(B, Some("tape")),
        tracked(C, Some("other")),
    ];
    assert_eq!(
        reconcile(&prev, &live(&[A, D, E, C]), Some((1, 2))),
        [
            tracked(A, None),
            tracked(D, None),
            tracked(E, None),
            tracked(C, Some("other"))
        ]
    );
    let prev = [
        tracked(D, None),
        tracked(A, None),
        tracked(B, Some("tape")),
        tracked(C, Some("other")),
    ];
    assert_eq!(
        reconcile(&prev, &live(&[A, E, C]), Some((2, 1))),
        [
            tracked(A, None),
            tracked(E, None),
            tracked(C, Some("other"))
        ]
    );
    assert_eq!(
        reconcile(&prev, &live(&[D, E, B, C]), Some((1, 1))),
        [
            tracked(D, None),
            tracked(E, None),
            tracked(B, Some("tape")),
            tracked(C, Some("other"))
        ]
    );
}

#[test]
fn list_and_select_do_not_inherit_ownership_of_a_cross_site_replacement() {
    for args in [
        json!({"action":"list"}),
        json!({"action":"select","index":0}),
    ] {
        let mut state = TabState {
            tabs: Some(vec![tracked(A, Some("tape")), tracked(B, None)]),
            current_index: Some(0),
            ..Default::default()
        };
        observed(
            &mut state,
            BROWSER_TABS,
            args,
            false,
            &format!("### Result\n- 0: (current) [replacement]({C})\n- 1: [owner]({B})"),
        );
        assert_eq!(owners(&state), [None, None]);
        assert!(!state.owns(CloseTarget::Current, "tape"));
    }
}

#[test]
fn newly_appeared_tabs_remain_unowned_during_other_tools() {
    let mut state = TabState {
        tabs: Some(vec![tracked(A, Some("tape"))]),
        current_index: Some(0),
        ..Default::default()
    };
    observed(
        &mut state,
        "browser_click",
        json!({}),
        false,
        "### Open tabs\n- 0: [dragged](https://b.test/)\n- 1: (current) [mine](https://a.test/)",
    );
    assert_eq!(owners(&state), [None, Some("tape")]);
    assert_eq!(state.current_index, Some(1));
}

#[test]
fn cleanup_spawned_blank_requires_an_entirely_owned_previous_group() {
    let blank = [tracked(BLANK, None)];
    assert!(spawned_blank(
        &[tracked(A, Some("tape"))],
        &blank,
        Some("tape")
    ));
    assert!(!spawned_blank(
        &[tracked(BLANK, Some("tape"))],
        &blank,
        Some("tape")
    ));
    assert!(!spawned_blank(
        &[tracked(A, Some("tape")), tracked(B, None)],
        &blank,
        Some("tape")
    ));
    assert!(!spawned_blank(
        &[tracked(A, Some("other"))],
        &blank,
        Some("tape")
    ));
    assert!(spawned_blank(&[tracked(A, Some("other"))], &blank, None));
    let concurrent = [tracked(A, Some("tape")), tracked(B, Some("other"))];
    for target in [Some("tape"), Some("other"), None] {
        assert!(spawned_blank(&concurrent, &blank, target));
    }
    assert!(!spawned_blank(&concurrent, &blank, Some("absent")));
    assert!(!spawned_blank(&[], &blank, None));
    assert!(!spawned_blank(&concurrent, &[tracked(A, None)], None));
}

#[test]
fn page_only_replies_preserve_other_tabs_and_use_a_unique_match_when_needed() {
    let mut state = TabState {
        tabs: Some(vec![
            tracked(A, None),
            tracked(B, Some("other")),
            tracked(C, Some("tape")),
        ]),
        current_index: None,
        ..Default::default()
    };
    observed(
        &mut state,
        "browser_snapshot",
        json!({}),
        false,
        &format!("### Page\n- Page URL: {B}"),
    );
    assert_eq!(state.current_index, Some(1));
    assert_eq!(owners(&state), [None, Some("other"), Some("tape")]);
    let redirected = "https://redirected.test/";
    observed(
        &mut state,
        "browser_evaluate",
        json!({}),
        false,
        &format!("### Page\n- Page URL: {redirected}"),
    );
    assert_eq!(
        state.tabs.as_ref().unwrap()[1],
        tracked(redirected, Some("other"))
    );
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"new"}),
        false,
        "### Page\n- Page URL: about:blank",
    );
    assert_eq!(state.current_index, Some(3));
    assert_eq!(
        owners(&state),
        [None, Some("other"), Some("tape"), Some("tape")]
    );

    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"select","index":0}),
        false,
        &format!("### Page\n- Page URL: {A}"),
    );
    assert_eq!(state.current_index, Some(0));
    assert!(!state.owns(CloseTarget::Current, "tape"));

    let mut ambiguous = TabState {
        tabs: Some(vec![tracked(A, None), tracked(A, Some("other"))]),
        current_index: None,
        ..Default::default()
    };
    observed(
        &mut ambiguous,
        "browser_click",
        json!({}),
        false,
        &format!("### Page\n- Page URL: {A}"),
    );
    assert_eq!(ambiguous.current_index, None);
    assert_eq!(owners(&ambiguous), [None, Some("other")]);
}

#[test]
fn malformed_close_indices_do_not_resolve_to_a_tracked_current_tab() {
    let state = TabState {
        tabs: Some(vec![tracked(A, Some("tape"))]),
        current_index: Some(0),
        ..Default::default()
    };
    for index in [json!(-1), json!(1.0), json!("0"), json!(true), json!([])] {
        let close = json!({"action":"close","index":index});
        let select = json!({"action":"select","index":index});
        let call = Call::new(BROWSER_TABS, close.as_object().unwrap());
        assert!(matches!(call, Call::Close(CloseTarget::Invalid)));
        assert!(!call.switches_active(state.current_index));
        assert!(!state.owns(CloseTarget::Invalid, "tape"));
        let call = Call::new(BROWSER_TABS, select.as_object().unwrap());
        assert!(matches!(call, Call::Select(None)));
        assert!(!call.switches_active(state.current_index));
    }
    assert!(state.owns(CloseTarget::Current, "tape"));
    assert!(state.owns(CloseTarget::Index(0), "tape"));
}

#[test]
fn page_only_close_removes_closed_tab_and_does_not_overwrite_remaining_owner() {
    let mut state = TabState {
        tabs: Some(vec![tracked(A, None), tracked(B, Some("tape"))]),
        current_index: Some(1),
        ..Default::default()
    };
    observed(
        &mut state,
        BROWSER_TABS,
        json!({"action":"close","index":1}),
        false,
        &format!("### Page\n- Page URL: {A}"),
    );
    assert_eq!(state.tabs.as_deref(), Some(&[tracked(A, None)][..]));
    assert_eq!(state.current_index, Some(0));
    assert!(!state.owns(CloseTarget::Current, "tape"));
}

#[tokio::test(start_paused = true)]
async fn detach_is_scoped_bounded_and_never_a_cleanup_candidate() {
    let owner = TabOwner::new("topic", Some("thread".into()));
    let continuation = TabOwner::new("later", Some("thread".into()));
    let other = TabOwner::new("task", None);
    let mut state = TabState::default();
    let report = |s: &str| CallToolResult::success(vec![ContentBlock::text(s.to_owned())]);
    state.observe_with_owner(
        BROWSER_TABS,
        Call::New,
        &report(&format!("### Page\n- Page URL: {A}")),
        Some(&owner),
        Some(A),
        None,
    );
    state.observe_with_owner(
        "browser_snapshot",
        Call::Other,
        &report("### Snapshot\n```yaml\n### Events\nChrome may have detached the debugger\n```"),
        Some(&owner),
        None,
        None,
    );
    assert!(!state.just_detached && state.has_owned(None));
    let detach = report(&format!(
        "### Events\n- Current tab was closed: {A}\n- Chrome may have detached the debugger\n### Open tabs\nNo open tabs."
    ));
    for _ in 0..18 {
        state.observe_with_owner(
            "browser_click",
            Call::Other,
            &detach,
            Some(&owner),
            None,
            None,
        );
    }
    assert_eq!(state.detached_tabs.len(), 16);
    assert!(state.just_detached && !state.has_owned(None));
    assert!(state.blocked("HTTPS://A.TEST:443", Some(&continuation)));
    assert!(state.blocked("a.test/else", Some(&owner)));
    assert!(!state.blocked(B, Some(&owner)));
    assert!(!state.blocked(A, Some(&other)));
    assert_eq!(state.same_site_tab(A, Some(&owner)), None);
    time::advance(Duration::from_secs(601)).await;
    assert!(!state.blocked(A, Some(&owner)));
    state.observe_with_owner(
        "browser_click",
        Call::Other,
        &detach,
        Some(&owner),
        None,
        None,
    );
    state.observe_with_owner(
        BROWSER_TABS,
        Call::List,
        &report(&format!("### Result\n- 0: (current) [Owner]({A})")),
        Some(&owner),
        None,
        None,
    );
    assert!(state.detached_tabs.is_empty());
    assert!(!state.has_owned(None));
}

#[test]
fn initial_request_and_recent_index_survive_refresh_and_close() {
    let mut state = TabState::default();
    let owner = TabOwner::new("one", Some("thread".into()));
    let follow = TabOwner::new("two", Some("thread".into()));
    let mut observe = |call, text: &str, owner: &TabOwner, url| {
        let result =
            CallToolResult::success(vec![ContentBlock::text(format!("### Result\n{text}"))]);
        state.observe_with_owner(BROWSER_TABS, call, &result, Some(owner), url, None);
    };
    observe(
        Call::New,
        "- 0: (current) [first](https://a.test/)",
        &owner,
        Some(A),
    );
    observe(
        Call::List,
        "- 0: (current) [first](https://a.test/?lang=en)",
        &owner,
        None,
    );
    observe(
        Call::New,
        "- 0: [first](https://a.test/?lang=en)\n- 1: (current) [other](https://b.test/)",
        &TabOwner::new("other", None),
        Some(B),
    );
    assert_eq!(state.reusable_tab_for_owner(A, Some(&follow)), Some(0));
    assert_eq!(state.switch_back(&follow), Some(0));
    assert_eq!(
        state.same_site_tab("a.test/different", Some(&follow)),
        Some(0)
    );
    assert_eq!(state.same_site_tab("b.test/different", Some(&follow)), None);
    let closed = CallToolResult::success(vec![ContentBlock::text(
        "### Result\n- 0: (current) [other](https://b.test/)",
    )]);
    state.observe_with_owner(
        BROWSER_TABS,
        Call::Close(CloseTarget::Index(0)),
        &closed,
        Some(&owner),
        None,
        None,
    );
    assert_eq!(state.switch_back(&owner), None);
    assert_eq!(state.last_tab_by_owner.get("other"), Some(&0));
}

#[test]
fn refresh_tracks_the_last_used_tab_even_when_other_owned_indices_shift() {
    let owner = TabOwner::new("mine", None);
    let mut state = TabState {
        tabs: Some(vec![
            tracked(A, Some("mine")),
            tracked(B, Some("mine")),
            tracked(C, Some("other")),
        ]),
        current_index: Some(1),
        ..Default::default()
    };
    state.sync_last_tabs();
    let mut tabs = live(&[D, A, B, C]);
    tabs[3].current = true;
    state.update(Call::List, true, &tabs, Some(&owner), None);
    state.sync_last_tabs();
    assert_eq!(state.switch_back(&owner), Some(2));
    state.current_index = Some(0);
    assert_eq!(state.switch_back(&owner), None);
}

#[test]
fn a_focused_tab_discovered_by_snapshot_cannot_be_a_child_created_by_the_assistant() {
    let mut state = TabState {
        tabs: Some(vec![tracked(A, Some("tape"))]),
        current_index: Some(0),
        ..Default::default()
    };
    observed(
        &mut state,
        "browser_snapshot",
        json!({}),
        false,
        "### Open tabs\n- 0: [Mine](https://a.test/)\n- 1: (current) [Owner](https://b.test/)",
    );
    assert_eq!(owners(&state), [Some("tape"), None]);
    assert_eq!(state.switch_back(&TabOwner::new("tape", None)), None);
}

#[test]
fn single_tab_detach_takes_the_warning_from_error_and_url_from_events() {
    let owner = TabOwner::new("task", None);
    let mut state = TabState {
        tabs: Some(vec![tracked(B, Some("task"))]),
        current_index: Some(0),
        ..Default::default()
    };
    let error = |text: &str| CallToolResult::error(vec![ContentBlock::text(text.to_owned())]);
    let spoof = error(
        "### Error\n```yaml\nChrome may have detached the debugger\n```\n### Events\n```\ndetached the debugger\n```",
    );
    state.observe_with_owner(
        "browser_snapshot",
        Call::Other,
        &spoof,
        Some(&owner),
        None,
        Some(B.into()),
    );
    assert!(!state.just_detached);
    let detached = error(
        "### Error\nNo open tabs. The page was closed before a snapshot could be captured.\nChrome may have detached the debugger...\n### Open tabs\nNo open tabs.\n### Events\n- Current tab was closed: https://a.test/",
    );
    state.observe_with_owner(
        "browser_snapshot",
        Call::Other,
        &detached,
        Some(&owner),
        None,
        Some(B.into()),
    );
    assert!(state.just_detached && state.is_known_empty());
    assert!(state.blocked(A, Some(&owner)));
    assert!(state.blocked("https://a.test/profile", Some(&owner)));
    assert!(!state.blocked(B, Some(&owner)));
}

#[test]
fn detach_without_a_list_shifts_another_owners_last_tab() {
    let mut state = TabState {
        tabs: Some(vec![
            tracked(A, Some("one")),
            tracked(B, Some("two")),
            tracked(C, Some("two")),
        ]),
        current_index: Some(0),
        last_tab_by_owner: HashMap::from([("two".to_owned(), 2)]),
        ..Default::default()
    };
    let result = CallToolResult::error(vec![ContentBlock::text(
        "### Error\nChrome may have detached the debugger",
    )]);
    state.observe(
        "browser_snapshot",
        Call::Other,
        &result,
        Some("one"),
        None,
        None,
    );
    assert_eq!(state.last_tab_by_owner["two"], 1);
    assert_eq!(state.url_at(1), Some(C));
}
