use std::{
    collections::{HashMap, VecDeque},
    future::pending,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use cortana_core::{
    Agent, AssistantMessage, BoxError, Delta, EntryKind, Hook, InMemoryTapeStore, LlmRequest,
    LlmResponse, Message, Model, RunContext, RunOptions, Tape, ToolCall, ToolResult,
};
use cortana_topic::{
    CompactContext, JudgeKind, RouteHint, RouteHow, RouteOutcome, RouteRequest, TOPIC_STATE_KEY,
    TopicActivity, TopicState, TopicWork, Topics, TopicsConfig, run_topic,
};
use serde_json::{Value, json};
use tokio::{sync::Barrier, time::Instant};

const INTERJECTION_FRAME: &str = "[Sent while you were working on this topic. Answer with reply now if it should reach the owner before your final reply. Adjust or stop your current work if this changes it; otherwise carry on.]\n";
const LEGACY_INTERJECTION_FRAME: &str = "[Sent while you were working. Answer with reply now if it should reach the owner before your final reply. Start independent new work as a background task. Carry on unless this changes or stops your work.]\n";

#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Result<&'static str, &'static str>>>,
    requests: Mutex<Vec<LlmRequest>>,
}

impl Script {
    fn new(replies: impl IntoIterator<Item = Result<&'static str, &'static str>>) -> Arc<Self> {
        Arc::new(Self {
            replies: Mutex::new(replies.into_iter().collect()),
            ..Self::default()
        })
    }
}

#[async_trait]
impl Model for Script {
    async fn complete(
        &self,
        request: &LlmRequest,
        _: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<LlmResponse, BoxError> {
        self.requests.lock().unwrap().push(request.clone());
        let text = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected model call")?;
        Ok(response(text, None))
    }
}

fn response(text: &str, provider_data: Option<Value>) -> LlmResponse {
    LlmResponse {
        message: AssistantMessage {
            content: text.into(),
            provider_data,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn setup(judge: Arc<dyn Model>, kind: JudgeKind) -> (Arc<InMemoryTapeStore>, Topics) {
    let store = Arc::new(InMemoryTapeStore::default());
    let unused = Script::new([]);
    let config = TopicsConfig::new(judge, kind, unused.clone(), unused, 64_000);
    (store.clone(), Topics::new(store, config))
}

async fn user(tape: &Tape, text: &str) -> u64 {
    tape.append(EntryKind::Message(Message::User(text.into())), Value::Null)
        .await
        .unwrap()
        .at
}

fn running(prompt: &str) -> TopicActivity {
    TopicActivity::Running {
        prompt: prompt.into(),
        pending: Vec::new(),
    }
}

#[tokio::test]
async fn legacy_tape_is_opened_once_with_its_current_fallback_title() {
    let judge = Script::new([]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let legacy = Tape::new("conv", store.clone());
    user(&legacy, "Archived text").await;
    legacy
        .handoff("topic", json!("previous topic"))
        .await
        .unwrap();
    user(&legacy, "Latest notes").await;
    let last_at = user(&legacy, "Newest message").await;
    let first = topics.list("conv", true).await.unwrap().pop().unwrap();
    assert_eq!(
        (
            first.id,
            first.tape.as_str(),
            first.title.as_str(),
            first.last_at
        ),
        (1, "conv", "Latest notes", last_at)
    );
    assert_eq!(topics.get("conv", 1).await.unwrap(), Some(first));
    assert_eq!(
        Tape::new("conv~topics", store)
            .entries()
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(judge.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn openai_routes_empty_single_and_numbered_candidates() {
    let judge = Script::new([
        Ok("continue"),
        Ok("2"),
        Ok("new"),
        Ok(" 3 extra"),
        Ok("9 invalid"),
    ]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let first = topics
        .route("conv", "1", "Topic one", RouteHint::Auto)
        .await
        .unwrap();
    assert_eq!(
        (first.topic_id, first.is_new, first.how, first.uncertain),
        (1, true, RouteHow::Auto, false)
    );
    let tape = Tape::new(&*first.tape, store);
    user(&tape, "first owner text").await;
    tape.handoff("compact", json!("retained summary"))
        .await
        .unwrap();
    user(&tape, "older dialogue").await;
    user(&tape, &format!("{LEGACY_INTERJECTION_FRAME}recent one")).await;
    user(&tape, &format!("{INTERJECTION_FRAME}recent two")).await;
    assert_eq!(
        topics
            .route("conv", "2", "Follow-up", RouteHint::Auto)
            .await
            .unwrap()
            .topic_id,
        1
    );
    let second = topics
        .route("conv", "3", "Second topic", RouteHint::New)
        .await
        .unwrap();
    assert_eq!(
        (second.topic_id, second.how, second.tape.as_str()),
        (2, RouteHow::Explicit, "conv~t2")
    );
    let pending_long = "测".repeat(400);
    let activity = HashMap::from([(
        1,
        TopicActivity::Running {
            prompt: "first owner text".into(),
            pending: vec![
                "earlier pending".into(),
                "first correction".into(),
                "second correction".into(),
                format!("{pending_long}pending tail"),
            ],
        },
    )]);
    let picked = topics
        .route_with_activity(
            "conv",
            "4",
            "  keep spacing\n",
            RouteHint::Quoted {
                text: Some("quoted data".into()),
            },
            &activity,
        )
        .await
        .unwrap();
    assert_eq!(picked.topic_id, 1);
    assert_eq!(
        topics
            .lookup_routed_message("conv", "4")
            .await
            .unwrap()
            .unwrap()
            .text,
        "  keep spacing\n"
    );
    assert!(
        topics
            .route("conv", "5", "Third topic", RouteHint::Auto)
            .await
            .unwrap()
            .is_new
    );
    for i in 4..=6 {
        topics
            .route(
                "conv",
                &format!("m-{i}"),
                &format!("Topic {i}"),
                RouteHint::New,
            )
            .await
            .unwrap();
    }
    assert_eq!(
        topics
            .route("conv", "6", "Numbered", RouteHint::Auto)
            .await
            .unwrap()
            .topic_id,
        4
    );
    let invalid = topics
        .route("conv", "7", "Bad judge answer", RouteHint::Auto)
        .await
        .unwrap();
    assert_eq!(
        (invalid.topic_id, invalid.how, invalid.uncertain),
        (4, RouteHow::Fallback, true)
    );

    let requests = judge.requests.lock().unwrap();
    assert_eq!(requests.len(), 5);
    assert!(requests[0].system.contains("continue or new"));
    let [Message::User(excerpt)] = requests[1].messages.as_slice() else {
        panic!("expected route excerpt");
    };
    for present in [
        "Candidate 1",
        "Candidate 2",
        "Owner: first owner text",
        "retained summary",
        "Owner: recent one",
        "Owner: recent two",
        "State: running",
        "Active prompt: first owner text",
        "Pending interjection: first correction\nPending interjection: second correction\n",
        "quoted data",
    ] {
        assert!(excerpt.contains(present), "missing {present}");
    }
    assert!(excerpt.contains(&format!(
        "Pending interjection: {pending_long}pending tail\n"
    )));
    assert_eq!(excerpt.matches("Pending interjection:").count(), 4);
    assert!(excerpt.contains("earlier pending"));
    assert!(!excerpt.contains("First user message:"));
    assert!(!excerpt.contains("[Sent while you were working"));
    assert!(excerpt.contains("older dialogue"));
    let [Message::User(candidates)] = requests[3].messages.as_slice() else {
        panic!("expected route excerpt");
    };
    assert_eq!(candidates.matches("Candidate ").count(), 5);
    assert!(candidates.contains("Title: Topic one"));
    assert!(!candidates.contains("Title: Second topic"));
}

#[tokio::test]
async fn single_running_candidate_requires_a_confirmed_continuation() {
    let judge = Script::new([
        Ok("continue"),
        Ok("new"),
        Err("offline judge failure"),
        Ok("invalid choice"),
    ]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let prompt = "Prepare migration notes";
    let activity = HashMap::from([(1, running(prompt))]);
    for (conversation, text, expected) in [
        (
            "supplement",
            "Use staging",
            (1, false, RouteHow::Auto, false),
        ),
        ("separate", "Plan lunch", (2, true, RouteHow::Auto, false)),
        ("error", "More work", (2, true, RouteHow::Fallback, true)),
        ("invalid", "More work", (2, true, RouteHow::Fallback, true)),
    ] {
        topics
            .route(conversation, "start", prompt, RouteHint::New)
            .await
            .unwrap();
        user(&Tape::new(conversation, store.clone()), prompt).await;
        let route = topics
            .route_with_activity(conversation, "next", text, RouteHint::Auto, &activity)
            .await
            .unwrap();
        assert_eq!(
            (route.topic_id, route.is_new, route.how, route.uncertain),
            expected
        );
    }
    for request in judge.requests.lock().unwrap().iter() {
        assert!(request.system.contains("queued to work on it"));
        assert!(request.system.contains("handled inside that work"));
        assert!(
            request
                .system
                .contains("just because it arrived immediately")
        );
        assert!(
            request
                .system
                .ends_with("Answer with exactly one word: continue or new.")
        );
        let [Message::User(excerpt)] = request.messages.as_slice() else {
            panic!("expected route excerpt");
        };
        assert!(excerpt.contains(&format!("State: running\nActive prompt: {prompt}\n")));
        assert_eq!(excerpt.matches(prompt).count(), 1);
        assert!(!excerpt.contains("First user message:") && !excerpt.contains("Owner:"));
    }
}

#[tokio::test]
async fn openai_distinguishes_running_work_idle_followups_and_new_topics() {
    let judge = Script::new([Ok("2."), Ok("Candidate 2"), Ok("tOpIc 2"), Ok("new")]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store);
    seed(&ledger, 1, 2).await;
    seed(&ledger, 2, 1).await;
    let activity = HashMap::from([(1, running("Prepare migration notes"))]);
    for (id, text, expected_topic) in [
        ("supplement", "Use staging", 1),
        ("follow-up", "Check the earlier invoice", 2),
        ("correction", "Use the test database instead", 1),
        ("unrelated", "Plan lunch", 3),
    ] {
        let route = topics
            .route_with_activity("conv", id, text, RouteHint::Auto, &activity)
            .await
            .unwrap();
        assert_eq!(
            (route.topic_id, route.is_new, route.how, route.uncertain),
            (expected_topic, expected_topic == 3, RouteHow::Auto, false),
        );
    }
    for request in judge.requests.lock().unwrap().iter() {
        assert!(request.system.contains("running or queued topic"));
        assert!(request.system.contains("continues an idle topic"));
        assert!(request.system.contains("unrelated topic, choose new"));
        assert!(
            request
                .system
                .contains("just because it arrived immediately")
        );
        assert!(request.system.ends_with(
            "Answer only with one of the numbered candidate indices, or new if none matches."
        ));
    }
}

#[tokio::test]
async fn numbered_choices_accept_wrappers_and_reject_unknown_answers() {
    for (answer, expected) in [
        ("**2**", (1, RouteHow::Auto, false)),
        ("#2", (1, RouteHow::Auto, false)),
        ("- 2", (1, RouteHow::Auto, false)),
        ("Candidate # 2", (1, RouteHow::Auto, false)),
        ("invalid choice", (2, RouteHow::Fallback, true)),
        ("9 invalid", (2, RouteHow::Fallback, true)),
        ("Candidate 9", (2, RouteHow::Fallback, true)),
        ("---", (2, RouteHow::Fallback, true)),
    ] {
        let (_, topics) = setup(Script::new([Ok(answer)]), JudgeKind::OpenAi);
        for title in ["A", "B"] {
            topics
                .route("conv", title, title, RouteHint::New)
                .await
                .unwrap();
        }
        let route = topics
            .route("conv", "next", "Follow-up", RouteHint::Auto)
            .await
            .unwrap();
        assert_eq!(
            (route.topic_id, route.how, route.uncertain),
            expected,
            "{answer}"
        );
    }
}

struct Classifier {
    barrier: Barrier,
    answers: HashMap<&'static str, Result<(&'static str, Value), &'static str>>,
    requests: Mutex<Vec<LlmRequest>>,
}

#[async_trait]
impl Model for Classifier {
    async fn complete(
        &self,
        request: &LlmRequest,
        _: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<LlmResponse, BoxError> {
        self.barrier.wait().await;
        assert!(request.system.contains("continue or new"));
        self.requests.lock().unwrap().push(request.clone());
        let [Message::User(input)] = request.messages.as_slice() else {
            panic!("missing input")
        };
        let title = input
            .lines()
            .next()
            .unwrap()
            .strip_prefix("Title: ")
            .unwrap();
        let (choice, data) = self.answers[title].as_ref().map_err(|error| *error)?;
        Ok(response(choice, Some(data.clone())))
    }
}

#[tokio::test(start_paused = true)]
async fn typesafe_compares_binary_probabilities_in_parallel() {
    for (probabilities, expected) in [
        ([0.68, 0.75, 0.44], (2, RouteHow::Auto, true)),
        ([0.20, 0.66, 0.44], (2, RouteHow::Auto, false)),
        ([0.20, 0.63, 0.44], (2, RouteHow::Auto, true)),
        ([0.20, 0.49, 0.44], (4, RouteHow::Auto, false)),
    ] {
        let answers = ["A", "B", "C"]
            .into_iter()
            .zip(probabilities.map(|p| {
                Ok((
                    if p >= 0.5 { "continue" } else { "new" },
                    json!({"probabilities":{"continue":p}}),
                ))
            }))
            .collect();
        let (_, topics) = setup(
            Arc::new(Classifier {
                barrier: Barrier::new(3),
                answers,
                requests: Mutex::default(),
            }),
            JudgeKind::TypeSafe,
        );
        for title in ["A", "B", "C"] {
            topics
                .route("conv", title, title, RouteHint::New)
                .await
                .unwrap();
        }
        let start = Instant::now();
        let verdict = topics
            .route("conv", "shape", "Find the best match", RouteHint::Auto)
            .await
            .unwrap();
        assert_eq!((verdict.topic_id, verdict.how, verdict.uncertain), expected);
        assert_eq!(start.elapsed(), Duration::ZERO);
    }
}

#[tokio::test(start_paused = true)]
async fn typesafe_handles_missing_probabilities_failures_and_one_candidate() {
    let (_, empty) = setup(
        Arc::new(Classifier {
            barrier: Barrier::new(2),
            answers: HashMap::from([("A", Err("failed")), ("B", Err("failed"))]),
            requests: Mutex::default(),
        }),
        JudgeKind::TypeSafe,
    );
    for title in ["A", "B"] {
        empty
            .route("conv", title, title, RouteHint::New)
            .await
            .unwrap();
    }
    let fallback = empty
        .route("conv", "text", "Ask", RouteHint::Auto)
        .await
        .unwrap();
    assert_eq!(
        (fallback.topic_id, fallback.how, fallback.uncertain),
        (2, RouteHow::Fallback, true)
    );

    let (_, topics) = setup(
        Arc::new(Classifier {
            barrier: Barrier::new(2),
            answers: HashMap::from([
                ("A", Ok(("continue", json!({"confidence":0.61})))),
                ("B", Err("failed")),
            ]),
            requests: Mutex::default(),
        }),
        JudgeKind::TypeSafe,
    );
    for title in ["A", "B"] {
        topics
            .route("conv", title, title, RouteHint::New)
            .await
            .unwrap();
    }
    let best = topics
        .route("conv", "text", "Ask", RouteHint::Auto)
        .await
        .unwrap();
    assert_eq!((best.topic_id, best.uncertain), (1, true));

    let (_, one) = setup(
        Arc::new(Classifier {
            barrier: Barrier::new(1),
            answers: HashMap::from([(
                "A",
                Ok(("continue", json!({"probabilities":{"continue":0.61}}))),
            )]),
            requests: Mutex::default(),
        }),
        JudgeKind::TypeSafe,
    );
    one.route("conv", "A", "A", RouteHint::New).await.unwrap();
    assert!(
        one.route("conv", "B", "Ask", RouteHint::Auto)
            .await
            .unwrap()
            .uncertain
    );
}

#[tokio::test]
async fn typesafe_uses_the_binary_prompt_for_each_candidates_activity() {
    for (text, probabilities, expected_topic) in [
        ("Use staging", [0.91, 0.20], 1),
        ("Check the earlier invoice", [0.15, 0.89], 2),
        ("Plan lunch", [0.08, 0.10], 3),
    ] {
        let judge = Arc::new(Classifier {
            barrier: Barrier::new(2),
            answers: ["Migration", "Invoice"]
                .into_iter()
                .zip(probabilities.map(|p| {
                    Ok((
                        if p >= 0.5 { "continue" } else { "new" },
                        json!({"probabilities":{"continue":p}}),
                    ))
                }))
                .collect(),
            requests: Mutex::default(),
        });
        let (_, topics) = setup(judge.clone(), JudgeKind::TypeSafe);
        for title in ["Migration", "Invoice"] {
            topics
                .route("conv", title, title, RouteHint::New)
                .await
                .unwrap();
        }
        let route = topics
            .route_with_activity(
                "conv",
                "next",
                text,
                RouteHint::Auto,
                &HashMap::from([(1, running("Prepare migration notes"))]),
            )
            .await
            .unwrap();
        assert_eq!(
            (route.topic_id, route.is_new, route.how, route.uncertain),
            (expected_topic, expected_topic == 3, RouteHow::Auto, false),
        );
        let requests = judge.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests.iter() {
            let [Message::User(excerpt)] = request.messages.as_slice() else {
                panic!("expected route excerpt");
            };
            if excerpt.starts_with("Title: Migration\n") {
                assert!(
                    excerpt.contains("State: running\nActive prompt: Prepare migration notes\n")
                );
                assert!(request.system.contains("handled inside that work"));
            } else {
                assert!(
                    excerpt.starts_with("Title: Invoice\n") && excerpt.contains("State: idle\n")
                );
                assert!(
                    request
                        .system
                        .starts_with("Decide whether the owner's new message continues this topic")
                );
            }
        }
    }
}

#[tokio::test]
async fn unavailable_multi_candidate_judges_fall_back_based_on_the_first_candidate() {
    for (kind, replies) in [
        (JudgeKind::OpenAi, vec![Ok("invalid choice")]),
        (JudgeKind::OpenAi, vec![Err("offline judge failure")]),
        (
            JudgeKind::TypeSafe,
            vec![Ok("invalid choice"), Err("offline judge failure")],
        ),
    ] {
        for (active_id, expected_topic) in [(2, 3), (1, 2)] {
            let (_, topics) = setup(Script::new(replies.iter().copied()), kind);
            for title in ["A", "B"] {
                topics
                    .route("conv", title, title, RouteHint::New)
                    .await
                    .unwrap();
            }
            let activity = HashMap::from([(
                active_id,
                TopicActivity::Queued {
                    prompts: vec!["Queued work".into()],
                },
            )]);
            let route = topics
                .route_with_activity("conv", "next", "Follow-up", RouteHint::Auto, &activity)
                .await
                .unwrap();
            assert_eq!(
                (route.topic_id, route.is_new, route.how, route.uncertain),
                (
                    expected_topic,
                    expected_topic == 3,
                    RouteHow::Fallback,
                    true
                ),
            );
        }
    }
}

struct Slow;

#[async_trait]
impl Model for Slow {
    async fn complete(
        &self,
        _: &LlmRequest,
        _: &mut (dyn FnMut(Delta) + Send),
    ) -> Result<LlmResponse, BoxError> {
        pending().await
    }
}

#[tokio::test(start_paused = true)]
async fn after_eight_seconds_the_judge_falls_back_with_uncertainty() {
    for (count, kind) in [
        (1, JudgeKind::OpenAi),
        (2, JudgeKind::OpenAi),
        (3, JudgeKind::TypeSafe),
    ] {
        for active in [false, true] {
            let (_, topics) = setup(Arc::new(Slow), kind);
            for n in 1..=count {
                topics
                    .route("conv", &n.to_string(), "Old topic", RouteHint::New)
                    .await
                    .unwrap();
            }
            let activity = if active {
                HashMap::from([(count, running("Old topic"))])
            } else {
                HashMap::new()
            };
            let start = Instant::now();
            let route = topics
                .route_with_activity("conv", "next", "Follow-up", RouteHint::Auto, &activity)
                .await
                .unwrap();
            assert_eq!(
                (route.topic_id, route.is_new, route.how, route.uncertain),
                (count + u64::from(active), active, RouteHow::Fallback, true)
            );
            assert_eq!(start.elapsed(), Duration::from_secs(8));
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

async fn seed(ledger: &Tape, id: u64, age_hours: u64) {
    let tape = if id == 1 {
        "conv".into()
    } else {
        format!("conv~t{id}")
    };
    ledger
        .event(
            "topic_open",
            json!({"topic":id, "tape": tape, "at": now() - age_hours * 3_600_000,
        "fallback_title":format!("Title {id}")}),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn dormant_topics_are_not_blindly_reused_but_explicit_routes_and_evidence_revive_them() {
    let judge = Script::new([Ok("continue")]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store.clone());
    seed(&ledger, 1, 27).await;
    seed(&ledger, 2, 25).await;
    user(
        &Tape::new("conv~t2", store),
        "Investigate OAuth token refresh PR #42",
    )
    .await;
    assert!(topics.list("conv", false).await.unwrap().is_empty());
    assert!(topics.get("conv", 2).await.unwrap().unwrap().dormant);
    // Concrete evidence matching dormant topic 2 triggers strict revival review and wakes it.
    let revived = topics
        .route(
            "conv",
            "oauth-check",
            "Any update on the OAuth token refresh PR #42?",
            RouteHint::Auto,
        )
        .await
        .unwrap();
    assert_eq!(revived.topic_id, 2);
    assert!(!revived.is_new);
    assert_eq!(judge.requests.lock().unwrap().len(), 1);
    // Explicit routing still wakes a dormant topic immediately.
    assert_eq!(
        topics
            .route("conv", "old", "Earlier", RouteHint::Topic(1))
            .await
            .unwrap()
            .how,
        RouteHow::Explicit
    );
    assert!(!topics.get("conv", 1).await.unwrap().unwrap().dormant);
    assert!(
        topics
            .route("conv", "bad", "Unknown", RouteHint::Topic(99))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn snapshots_preserve_topics_recent_routes_and_task_triggers() {
    let (store, topics) = setup(Script::new([]), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store);
    seed(&ledger, 1, 800).await;
    let old = now() - 31 * 86_400_000;
    ledger
        .event(
            "topic_route",
            json!({"topic":1,"message":"8","how":"auto","at":old,"text":"old"}),
        )
        .await
        .unwrap();
    ledger
        .event("topic_sent", json!({"topic":1,"messages":[9],"at":old}))
        .await
        .unwrap();
    ledger
        .event(
            "topic_task",
            json!({"topic":1,"task_id":3,"trigger_message_id":8,"at":old}),
        )
        .await
        .unwrap();
    topics
        .route("conv", "21", "fresh", RouteHint::New)
        .await
        .unwrap();
    topics
        .record_reply("conv", 2, &[31, 32], Some(21))
        .await
        .unwrap();
    topics.record_task("conv", 2, 4, Some(21)).await.unwrap();
    for _ in 0..100 {
        topics.touch("conv", 2).await.unwrap();
    }
    let entries = ledger.entries().await.unwrap();
    let snapshot = entries
        .iter()
        .rev()
        .find_map(|entry| match &entry.kind {
            EntryKind::Anchor { name, state } if name == "topics" => Some(state),
            _ => None,
        })
        .unwrap();
    assert!(snapshot["topics"].get("1").is_some());
    assert!(snapshot["routed"].get("8").is_none());
    assert!(snapshot["sent"].get("9").is_none());
    assert!(snapshot["tasks"].get("3").is_none());
    assert_eq!(
        topics.lookup_external_message("conv", 32).await.unwrap(),
        Some(2)
    );
    assert_eq!(
        topics.lookup_reply_trigger("conv", 31).await.unwrap(),
        Some(21)
    );
    assert_eq!(
        topics.lookup_task_trigger("conv", 4, 2).await.unwrap(),
        Some(21)
    );
    assert_eq!(
        topics.lookup_task_trigger("conv", 3, 1).await.unwrap(),
        None
    );
    assert_eq!(
        topics.lookup_task_trigger("conv", 999, 2).await.unwrap(),
        Some(21)
    );
    let moved = topics.record_move("conv", "21", 1, "fresh").await.unwrap();
    assert_eq!(moved.id, 1);
    assert_eq!(
        topics.lookup_external_message("conv", 21).await.unwrap(),
        Some(1)
    );
}

struct Compact(Topics);

#[async_trait]
impl Hook for Compact {
    async fn on_run_start(&self, run: &RunContext, prompt: &str) -> Result<(), BoxError> {
        self.0.compact_with_input(run, prompt).await
    }
}

#[tokio::test]
async fn compaction_counts_tool_payloads_summarizes_and_never_opens_a_topic_anchor() {
    let store = Arc::new(InMemoryTapeStore::default());
    let summary = Script::new([Ok("  Keep the decision.\n")]);
    let judge = Script::new([]);
    let topics = Topics::new(
        store.clone(),
        TopicsConfig::new(
            judge.clone(),
            JudgeKind::OpenAi,
            judge.clone(),
            summary.clone(),
            10,
        ),
    );
    let main = Script::new([Ok("Done")]);
    let agent = Agent::builder(main.clone())
        .store(store)
        .context(Arc::new(CompactContext))
        .hook(Arc::new(Compact(topics)))
        .build();
    let tape = agent.tape("conv");
    tape.handoff("topic", json!("Legacy boundary"))
        .await
        .unwrap();
    user(&tape, "Earlier owner input").await;
    tape.append(
        EntryKind::Message(Message::Assistant(AssistantMessage {
            tool_calls: vec![ToolCall {
                id: "call".into(),
                name: "lookup".into(),
                arguments: json!({"file":"notes"}),
            }],
            ..Default::default()
        })),
        Value::Null,
    )
    .await
    .unwrap();
    tape.append(
        EntryKind::Message(Message::Tool(ToolResult {
            call_id: "call".into(),
            name: "lookup".into(),
            content: "Pinned result. ".repeat(24),
            is_error: false,
            images: Vec::new(),
        })),
        Value::Null,
    )
    .await
    .unwrap();
    assert_eq!(
        agent
            .run(&tape, "Follow-up", RunOptions::default())
            .await
            .unwrap()
            .text,
        "Done"
    );
    let entries = tape.entries().await.unwrap();
    let anchors: Vec<_> = entries
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::Anchor { name, state } => Some((name.as_str(), state)),
            _ => None,
        })
        .collect();
    assert_eq!(anchors.len(), 2);
    assert_eq!(anchors[0], ("topic", &json!("Legacy boundary")));
    assert_eq!(anchors[1].0, "compact");
    assert_eq!(anchors[1].1["v"], 2);
    assert_eq!(anchors[1].1["progress"]["next_step"], "Keep the decision.");
    let summaries = summary.requests.lock().unwrap();
    let [Message::User(input)] = summaries[0].messages.as_slice() else {
        panic!("missing summary input");
    };
    assert!(input.contains("Tool call lookup:") && input.contains("Pinned result"));
    assert!(!input.contains("Legacy boundary"));
    assert_eq!(
        main.requests.lock().unwrap()[0].messages.last(),
        Some(&Message::User("Follow-up".into()))
    );
    assert!(judge.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn titles_are_generated_once_and_other_topics_only_show_their_titles_and_statuses() {
    let store = Arc::new(InMemoryTapeStore::default());
    let judge = Script::new([]);
    let title = Script::new([Ok("  “一二三四五六七八九十甲乙丙丁！”\nextra")]);
    let topics = Topics::new(
        store,
        TopicsConfig::new(
            judge.clone(),
            JudgeKind::TypeSafe,
            title.clone(),
            judge.clone(),
            64_000,
        ),
    );
    for i in 1..=8 {
        topics
            .route(
                "private:secret",
                &i.to_string(),
                &format!("Topic {i}"),
                RouteHint::New,
            )
            .await
            .unwrap();
    }
    let result = topics
        .generate_title(
            "private:secret",
            8,
            &format!("{LEGACY_INTERJECTION_FRAME}Message"),
            "Response",
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result, "一二三四五六七八九十甲乙");
    assert!(
        topics
            .generate_title("private:secret", 8, "Again", "Again")
            .await
            .unwrap()
            .is_none()
    );
    {
        let requests = title.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0].messages,
            [Message::User("Owner: Message\nCortana: Response".into())]
        );
    }
    assert!(judge.requests.lock().unwrap().is_empty());
    let prompt = topics
        .other_topics_prompt("private:secret", 7, &HashMap::from([(8, "running")]))
        .await
        .unwrap()
        .unwrap();
    assert!(prompt.len() <= 900 && prompt.contains(&format!("{result} (running)")));
    assert_eq!(prompt.matches("\n- ").count(), 5);
    assert!(!prompt.contains("private:secret") && !prompt.contains("Topic 7"));
}

#[test]
fn topic_state_round_trips_and_accepts_missing_reply_to() {
    let metadata = TopicState {
        id: 2,
        title: "work".into(),
        tape: "conv~t2".into(),
        reply_to: None,
    };
    let state = serde_json::to_value(&metadata).unwrap();
    assert!(state.get("reply_to").is_none());
    let run = RunContext {
        run_id: "test".into(),
        tape: Tape::new("conv~t2", Arc::new(InMemoryTapeStore::default())),
        state: Arc::new(serde_json::Map::from_iter([(
            TOPIC_STATE_KEY.into(),
            state,
        )])),
        step: 1,
    };
    assert_eq!(run_topic(&run), Some(metadata));
}

#[tokio::test]
async fn punctuated_judge_tokens_and_running_dormant_topics_route_cleanly() {
    let judge = Script::new([Ok("2.")]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store);
    seed(&ledger, 1, 25).await;
    topics
        .route("conv", "m2", "Fresh topic", RouteHint::New)
        .await
        .unwrap();

    let routed = topics
        .route_with_activity(
            "conv",
            "m3",
            "Follow up on dormant work",
            RouteHint::Auto,
            &HashMap::from([(1, running("running dormant job"))]),
        )
        .await
        .unwrap();
    assert_eq!(routed.topic_id, 1);
    assert_eq!(routed.how, RouteHow::Auto);
    assert!(!routed.uncertain);
    assert!(matches!(
        &judge.requests.lock().unwrap()[0].messages[0],
        Message::User(text) if text.contains("Title 1")
    ));

    let (_store2, single) = setup(Script::new([Ok("continue.")]), JudgeKind::OpenAi);
    single
        .route("one", "a", "First", RouteHint::New)
        .await
        .unwrap();
    let follow = single
        .route("one", "b", "Second", RouteHint::Auto)
        .await
        .unwrap();
    assert_eq!(follow.topic_id, 1);
    assert_eq!(follow.how, RouteHow::Auto);
    assert!(!follow.uncertain);
}

#[tokio::test]
async fn older_active_topics_keep_their_slots_and_recency_order() {
    let judge = Script::new([Ok("4")]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store);
    for (id, age) in [(1, 26), (2, 25), (3, 5), (4, 4), (5, 3), (6, 2), (7, 1)] {
        seed(&ledger, id, age).await;
    }
    let queued_long = "排".repeat(600);
    let activity = HashMap::from([
        (1, running("Running work")),
        (
            2,
            TopicActivity::Queued {
                prompts: vec![
                    "Waiting to start".into(),
                    "Second queued message".into(),
                    format!("{queued_long}queued tail"),
                    "fourth prompt".into(),
                ],
            },
        ),
    ]);
    let route = topics
        .route_with_activity(
            "conv",
            "next",
            "Follow up on queued work",
            RouteHint::Auto,
            &activity,
        )
        .await
        .unwrap();
    assert_eq!(route.topic_id, 2);
    let requests = judge.requests.lock().unwrap();
    let [Message::User(excerpt)] = requests[0].messages.as_slice() else {
        panic!("expected route excerpt");
    };
    let titles: Vec<_> = excerpt
        .lines()
        .filter_map(|line| line.strip_prefix("Title: "))
        .collect();
    assert_eq!(
        titles,
        ["Title 7", "Title 6", "Title 5", "Title 2", "Title 1"]
    );
    assert!(excerpt.contains(
        "State: queued\nQueued prompt: Waiting to start\nQueued prompt: Second queued message\n"
    ));
    assert!(excerpt.contains(&format!("Queued prompt: {queued_long}queued tail\n")));
    assert_eq!(excerpt.matches("Queued prompt:").count(), 4);
    assert!(excerpt.contains("fourth prompt"));
}

async fn judge_message(
    topics: &Topics,
    text: &str,
    activity: &HashMap<u64, TopicWork>,
    memory: &[String],
) -> RouteOutcome {
    topics
        .route_in_space(
            "conv",
            RouteRequest {
                channel: "desktop",
                message_id: "next",
                text,
                hint: RouteHint::Auto,
                activity,
                memory_excerpts: memory,
                allow_ambiguous: true,
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn typesafe_only_clarifies_competing_continuations_without_a_dominant_thread() {
    for (scores, age_minutes, text, expected) in [
        ([0.54, 0.43], 2, "进展如何", Some(1)),
        ([0.65, 0.61], 120, "进展如何", Some(1)),
        ([0.65, 0.61], 2, "继续", None),
        ([0.61, 0.65], 20, "继续！", Some(1)),
        ([0.61, 0.65], 20, "2。", Some(1)),
        ([0.61, 0.65], 20, "继续，另外检查另一项工作", None),
        ([0.61, 0.65], 20, "新开", None),
    ] {
        let judge = Arc::new(Classifier {
            barrier: Barrier::new(2),
            answers: ["Title 1", "Title 2"]
                .into_iter()
                .zip(scores.map(|p| {
                    Ok((
                        if p >= 0.5 { "continue" } else { "new" },
                        json!({"probabilities":{"continue":p}}),
                    ))
                }))
                .collect(),
            requests: Mutex::default(),
        });
        let (store, topics) = setup(judge, JudgeKind::TypeSafe);
        let ledger = Tape::new("conv~topics", store);
        for (id, age) in [(1, 1), (2, age_minutes)] {
            seed(&ledger, id, 3).await;
            ledger
                .event(
                    "topic_route",
                    json!({"topic":id, "channel":"desktop", "message":id.to_string(),
                "at": now() - age * 60_000u64, "text":"request"}),
                )
                .await
                .unwrap();
        }
        let outcome = judge_message(&topics, text, &HashMap::new(), &[]).await;
        match outcome {
            RouteOutcome::Selected(d) => assert_eq!(expected, Some(d.topic_id), "{text}"),
            RouteOutcome::Ambiguous { candidates } => {
                assert_eq!(expected, None, "{text}");
                assert_eq!(candidates.len(), 2);
            }
        }
    }

    // Recency dominance must verify every close competitor, not just the runner-up.
    let judge = Arc::new(Classifier {
        barrier: Barrier::new(3),
        answers: ["Title 1", "Title 2", "Title 3"]
            .into_iter()
            .zip(
                [0.82, 0.76, 0.74]
                    .map(|p| Ok(("continue", json!({"probabilities":{"continue":p}})))),
            )
            .collect(),
        requests: Mutex::default(),
    });
    let (store, topics) = setup(judge, JudgeKind::TypeSafe);
    let ledger = Tape::new("conv~topics", store);
    for (id, age) in [(1, 1), (2, 120), (3, 2)] {
        seed(&ledger, id, 3).await;
        ledger
            .event(
                "topic_route",
                json!({"topic":id, "channel":"desktop", "message":id.to_string(),
                "at": now() - age * 60_000u64, "text":"request"}),
            )
            .await
            .unwrap();
    }
    match judge_message(&topics, "进展如何", &HashMap::new(), &[]).await {
        RouteOutcome::Ambiguous { candidates } => assert_eq!(candidates.len(), 3),
        RouteOutcome::Selected(d) => {
            panic!("expected Ambiguous with recent third topic, got {d:?}")
        }
    }
}

#[tokio::test(start_paused = true)]
async fn timeout_accepts_only_a_unique_short_continuation() {
    for (text, parallel, new) in [
        ("继续", false, false),
        ("OK！", false, false),
        ("2", false, false),
        ("继续", true, true),
        ("继续之前先帮我处理另一个独立需求", false, true),
    ] {
        let (_, topics) = setup(Arc::new(Slow), JudgeKind::TypeSafe);
        if parallel {
            topics
                .route("conv", "other", "other", RouteHint::New)
                .await
                .unwrap();
        }
        let first = topics
            .route("conv", "initial", "initial", RouteHint::New)
            .await
            .unwrap();
        let activity = HashMap::from([(first.topic_id, running("initial"))]);
        let start = Instant::now();
        let decision = topics
            .route_with_activity("conv", "next", text, RouteHint::Auto, &activity)
            .await
            .unwrap();
        assert_eq!(start.elapsed(), Duration::from_secs(8));
        assert_eq!((decision.how, decision.is_new), (RouteHow::Fallback, new));
        if !new {
            assert_eq!(decision.topic_id, first.topic_id);
        }
    }
}

#[tokio::test]
async fn dormant_evidence_needs_direct_overlap_and_a_single_confident_winner() {
    for (text, probabilities, revive) in [
        ("请继续处理青松批次的导出流程", vec![], false),
        ("紫竹项目。", vec![], false),
        ("#456", vec![0.80, 0.79], false),
        ("#456", vec![0.74, 0.51], false),
        ("#456", vec![0.80, 0.51], true),
    ] {
        let judge = Arc::new(Classifier {
            barrier: Barrier::new(2),
            answers: ["Title 1", "Title 2"]
                .into_iter()
                .zip(
                    probabilities
                        .iter()
                        .map(|p| Ok(("continue", json!({"probabilities":{"continue":p}})))),
                )
                .collect(),
            requests: Mutex::default(),
        });
        let (store, topics) = setup(judge.clone(), JudgeKind::TypeSafe);
        let ledger = Tape::new("conv~topics", store.clone());
        for (id, name) in [(1, "conv"), (2, "conv~t2")] {
            seed(&ledger, id, 60).await;
            user(&Tape::new(name, store.clone()), "紫竹项目 #456").await;
        }
        let outcome = judge_message(
            &topics,
            text,
            &HashMap::new(),
            &["青松批次与紫竹项目 #456".into()],
        )
        .await;
        assert!(
            matches!(outcome, RouteOutcome::Selected(d) if d.is_new != revive && (!revive || d.topic_id == 1)),
            "{text}"
        );
        assert_eq!(judge.requests.lock().unwrap().len(), probabilities.len());
    }
}

#[tokio::test]
async fn background_touches_preserve_owner_recency_and_visible_reply_choices() {
    let judge = Script::new([Ok("1")]);
    let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store.clone());
    seed(&ledger, 1, 1).await;
    let mut work = HashMap::new();
    for id in 2..=7 {
        seed(&ledger, id, 48).await;
        ledger
            .event(
                "topic_touch",
                json!({"topic":id,"at":now(),"channel":"desktop"}),
            )
            .await
            .unwrap();
        work.insert(
            id,
            TopicWork {
                background_tasks: vec!["timer".into()],
                ..Default::default()
            },
        );
    }
    assert_eq!(topics.list("conv", false).await.unwrap().len(), 1);
    assert_eq!(topics.list("conv", true).await.unwrap()[0].id, 1);
    let tape = Tape::new("conv", store);
    user(&tape, "检查进展").await;
    for (id, text, failed) in [("ok", "中途询问", false), ("failed", "未送达", true)] {
        tape.append(
            EntryKind::Message(Message::Assistant(AssistantMessage {
                content: "内部步骤".into(),
                tool_calls: vec![ToolCall {
                    id: id.into(),
                    name: "reply".into(),
                    arguments: json!({"text":text}),
                }],
                ..Default::default()
            })),
            json!({}),
        )
        .await
        .unwrap();
        tape.append(
            EntryKind::Message(Message::Tool(ToolResult {
                name: "reply".into(),
                call_id: id.into(),
                is_error: failed,
                content: "回执".into(),
                images: vec![],
            })),
            json!({}),
        )
        .await
        .unwrap();
    }
    tape.append(
        EntryKind::Message(Message::Assistant(AssistantMessage {
            content: format!("开头{}选 1 还是 2？", "正文".repeat(1000)),
            ..Default::default()
        })),
        json!({}),
    )
    .await
    .unwrap();
    assert!(
        matches!(judge_message(&topics, "好", &work, &[]).await, RouteOutcome::Selected(d) if d.topic_id == 1)
    );
    let requests = judge.requests.lock().unwrap();
    let [Message::User(input)] = requests[0].messages.as_slice() else {
        panic!()
    };
    assert_eq!(input.matches("Candidate ").count(), 5);
    for part in [
        "Last owner message: 1 hours ago",
        "Last activity: 0 seconds ago",
        "中途询问",
        "开头",
        "\n...\n",
        "选 1 还是 2？",
    ] {
        assert!(input.contains(part), "{part}");
    }
    for part in ["未送达", "内部步骤", "回执"] {
        assert!(!input.contains(part));
    }
}

#[tokio::test]
async fn dormant_review_rejects_ambiguous_text_and_unscored_or_weak_binary_results() {
    let openai = Script::new([Ok("ambiguous 1,2")]);
    let (store, topics) = setup(openai.clone(), JudgeKind::OpenAi);
    let ledger = Tape::new("conv~topics", store.clone());
    for (id, name) in [(1, "conv"), (2, "conv~t2")] {
        seed(&ledger, id, 36).await;
        user(&Tape::new(name, store.clone()), "项目 #789").await;
    }
    assert!(
        matches!(judge_message(&topics, "#789", &HashMap::new(), &[]).await, RouteOutcome::Selected(d) if d.is_new)
    );
    assert!(
        !openai.requests.lock().unwrap()[0]
            .system
            .contains("ambiguous")
    );

    for (data, revive) in [
        (json!({}), false),
        (json!({"confidence":0.74}), false),
        (json!({"confidence":0.75}), true),
    ] {
        let judge = Arc::new(Classifier {
            barrier: Barrier::new(1),
            answers: HashMap::from([("Title 1", Ok(("continue", data)))]),
            requests: Mutex::default(),
        });
        let (store, topics) = setup(judge, JudgeKind::TypeSafe);
        seed(&Tape::new("conv~topics", store.clone()), 1, 36).await;
        user(&Tape::new("conv", store), "项目 #789").await;
        assert!(
            matches!(judge_message(&topics, "#789", &HashMap::new(), &[]).await, RouteOutcome::Selected(d) if d.is_new != revive)
        );
    }
}

#[tokio::test]
async fn active_and_dormant_judges_see_the_same_dialogue_across_checkpoints() {
    for age in [1, 36] {
        let judge = Script::new([Ok("continue")]);
        let (store, topics) = setup(judge.clone(), JudgeKind::OpenAi);
        seed(&Tape::new("conv~topics", store.clone()), 1, age).await;
        let tape = Tape::new("conv", store);
        user(&tape, "unrelated old topic").await;
        tape.handoff("topic", Value::Null).await.unwrap();
        user(&tape, &format!("opening {} constraints", "甲".repeat(1900))).await;
        for i in 0..12 {
            user(&tape, &format!("request-{i}")).await;
            let text = if i == 3 {
                "ticket #78453".into()
            } else {
                format!("answer-{i}")
            };
            tape.append(
                EntryKind::Message(Message::Assistant(response(&text, None).message)),
                Value::Null,
            )
            .await
            .unwrap();
            if i == 5 {
                tape.handoff("compact", json!("old checkpoint"))
                    .await
                    .unwrap();
            }
            if i == 9 {
                tape.handoff("compact", json!({
                    "v":2,
                    "pinned":{"goal":"summary goal","directives":[],"facts":[],"next_directive_id":1,"next_fact_id":1},
                    "progress":{"completed":["乙".repeat(4000)],"ruled_out":[],"open_questions":["which target?"],"next_step":"run checks"},
                    "coverage":{"generation":2,"covered_from_id":3,"covered_through_id":24,"omitted_entries":20,"omitted_images":0}
                })).await.unwrap();
            }
        }
        let outcome = topics
            .route_in_space(
                "conv",
                RouteRequest {
                    channel: "desktop",
                    message_id: "follow",
                    text: &format!("logs {} #78453 ready?", "丙".repeat(5000)),
                    hint: RouteHint::Quoted {
                        text: Some(format!("quote {} which one?", "丁".repeat(2500))),
                    },
                    activity: &HashMap::new(),
                    memory_excerpts: &[format!("#78453 {} memory tail", "戊".repeat(1600))],
                    allow_ambiguous: false,
                },
            )
            .await
            .unwrap();
        assert!(matches!(outcome, RouteOutcome::Selected(d) if !d.is_new));
        let requests = judge.requests.lock().unwrap();
        let [Message::User(input)] = requests[0].messages.as_slice() else {
            panic!()
        };
        assert!(input.contains("Goal: summary goal") && input.contains("Next step: run checks"));
        assert!(input.contains("which target?"));
        assert!(input.contains("First user message: opening ") && input.contains(" constraints"));
        assert!(!input.contains("unrelated old topic") && !input.contains("old checkpoint"));
        assert_eq!(input.matches("Owner: request-").count(), 10);
        assert!(input.contains("Owner: request-3\nCortana: ticket #78453\nOwner: request-4"));
        assert!(input.contains("Cortana: answer-9\nOwner: request-10"));
        assert!(input.contains("quote ") && input.contains("which one?"));
        assert!(input.contains("logs ") && input.contains("ready?"));
        assert_eq!(input.contains("memory tail"), age == 36);
    }
}

#[tokio::test]
async fn clarification_judges_receive_live_work_and_both_ends_of_every_message() {
    use cortana_topic::{ClarificationCandidate, ClarificationResolution, PendingClarification};
    for (kind, response) in [(JudgeKind::OpenAi, "1"), (JudgeKind::TypeSafe, "continue")] {
        let judge = Script::new([Ok(response)]);
        let (store, topics) = setup(judge.clone(), kind);
        user(&Tape::new("conv", store), "review the release").await;
        let long = "例".repeat(4800);
        let pending = PendingClarification {
            id: "clar".into(),
            asked_channel: "desktop".into(),
            original_message_id: "msg".into(),
            original_text: format!("original {long} original-tail"),
            original_attachments: vec![],
            original_reply_to: None,
            candidates: vec![ClarificationCandidate {
                topic_id: 1,
                tape: "conv".into(),
                label: "one".into(),
            }],
            prompt_text: format!("question {long} question-tail"),
            created_at: now(),
        };
        let work = HashMap::from([(
            1,
            TopicWork {
                foreground: Some(TopicActivity::Running {
                    prompt: "live request".into(),
                    pending: (0..7)
                        .map(|i| format!("revision {long} tail-{i}"))
                        .collect(),
                }),
                background_tasks: vec![format!("task {long} check tests"); 7],
                pending_approvals: 2,
            },
        )]);
        assert_eq!(
            topics
                .resolve_clarification_with_activity(
                    &pending,
                    &format!("answer {long} answer-tail"),
                    &work
                )
                .await,
            ClarificationResolution::Topic(1)
        );
        let requests = judge.requests.lock().unwrap();
        let [Message::User(input)] = requests[0].messages.as_slice() else {
            panic!()
        };
        for part in [
            "original ",
            "original-tail",
            "Clarification asked by Cortana:\nquestion ",
            "question-tail",
            "answer ",
            "answer-tail",
            "Active prompt: live request",
            "Owner: review the release",
            "tail-6",
            "check tests",
            "Pending owner approvals: 2",
        ] {
            assert!(input.contains(part), "{part}");
        }
        assert_eq!(input.matches("Pending interjection:").count(), 6);
        assert_eq!(input.matches("Running background task:").count(), 6);
        assert!(!input.contains("tail-0"));
    }
}
