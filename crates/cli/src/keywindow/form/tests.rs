use super::*;
use std::cell::{Cell, RefCell};

#[derive(Default)]
struct Fake {
    reply: Value,
    read_error: Cell<Option<IpcError>>,
    calls: RefCell<Vec<String>>,
    params: RefCell<Value>,
    keys: RefCell<[Option<Secret>; 2]>,
    fail: Vec<&'static str>,
}

impl Fake {
    fn new(rows: Value) -> Self {
        let mut keys = [None, None];
        for row in rows.as_array().into_iter().flatten() {
            if let Some(seat @ 1..=2) = row["seat"].as_u64()
                && row["has_key"] == true
                && row["shares_seat1_connection"] == false
            {
                keys[seat as usize - 1] = Some(Secret(format!("old-{seat}")));
            }
        }
        Self { reply: json!({"settings":{"supervisors":rows}}), keys: RefCell::new(keys), ..Self::default() }
    }

    fn call(&self, name: &str) -> Result<(), String> {
        self.calls.borrow_mut().push(name.into());
        if self.fail.contains(&name) { Err("操作失败".into()) } else { Ok(()) }
    }

    fn check_key(&self, seat: u8, expected: Option<&str>) {
        assert!(self.keys.borrow()[usize::from(seat - 1)].as_ref().map(|k| k.0.as_str()) == expected);
    }
}

impl Backend for Fake {
    async fn read(&self) -> Result<Value, IpcError> {
        self.calls.borrow_mut().push("read".into());
        if let Some(error) = self.read_error.take() {
            return Err(error);
        }
        Ok(self.reply.clone())
    }
    async fn test(&self, request: Test) -> Result<usize, String> {
        self.call("test")?;
        assert_eq!(request.seat, 1);
        assert_eq!(request.kind, ProviderKind::Anthropic);
        assert_eq!(request.base_url, "https://api.anthropic.com");
        assert_eq!(request.proxy.as_deref(), Some("http://proxy:8080"));
        assert!(request.key.is_none());
        Ok(12)
    }
    fn get_key(&self, seat: u8) -> Result<Option<Secret>, String> {
        self.call(&format!("get {seat}"))?;
        Ok(self.keys.borrow()[usize::from(seat - 1)].clone())
    }
    fn set_key(&self, seat: u8, key: &str) -> Result<(), String> {
        self.call(&format!("set {seat}"))?;
        self.keys.borrow_mut()[usize::from(seat - 1)] = Some(Secret(key.into()));
        Ok(())
    }
    async fn connections(&self, params: Value) -> Result<(), String> {
        assert!(!params.to_string().contains("draft"));
        self.params.replace(params);
        self.call("connections")
    }
    fn delete_key(&self, seat: u8) -> Result<(), String> {
        self.call(&format!("delete {seat}"))?;
        self.keys.borrow_mut()[usize::from(seat - 1)] = None;
        Ok(())
    }
}

fn stored(seat: u8) -> Value {
    json!({"seat":seat, "kind":"anthropic", "base_url":"https://api.anthropic.com", "has_key":true, "shares_seat1_connection":false, "proxy":"http://proxy:8080"})
}

fn key(i: usize) -> Event {
    Event::Key(i, Secret("draft".into()))
}

fn start(form: &mut Form, i: usize) -> (u64, Test) {
    let Action::Test(id, test) = form.event(Event::StartTest(i)) else { panic!("expected a test") };
    (id, test)
}

fn check_error(form: &mut Form, expected: &str, focus: Field) {
    let Action::Error(message, field) = form.event(Event::Save) else { panic!("expected validation failure") };
    assert_eq!(message, expected);
    assert_eq!(field, Some(focus));
    assert!(!form.saving);
}

#[tokio::test]
async fn opening_reports_the_protocol_mismatch_but_hides_other_read_errors() {
    let backend = Fake::new(json!([]));
    backend.read_error.set(Some(IpcError::VersionMismatch { ours: 1, theirs: 2 }));
    assert_eq!(Form::open(&backend).await.err().as_deref(), Some("后台进程的版本（协议 2）与当前程序（协议 1）不一致，请重新安装或重启 Collaborator。"));
    for error in [IpcError::Unavailable, IpcError::Timeout, IpcError::Protocol("invalid".into())] {
        backend.read_error.set(Some(error));
        assert_eq!(Form::open(&backend).await.err().as_deref(), Some("Collaborator 的后台进程没有运行，暂时无法读取和保存设置。"));
    }
}

#[tokio::test]
async fn malformed_or_duplicate_settings_cannot_overwrite_existing_seats() {
    for rows in [json!(null), json!([{"seat":1}]), json!([stored(3)]), json!([stored(1), stored(1)])] {
        assert_eq!(Form::open(&Fake::new(rows)).await.err().as_deref(), Some(UNAVAILABLE));
    }
}

#[tokio::test]
async fn saved_keys_are_only_referenced_for_testing_and_replacement_starts_masked() {
    let backend = Fake::new(json!([stored(1)]));
    let mut form = Form::open(&backend).await.unwrap();
    let view = form.view(0);
    assert_eq!((view.key, view.toggle), ("已保存（不显示）", "更换"));
    assert!(!view.key_enabled && !view.masked && view.toggle_visible && view.test_enabled);
    form.event(key(0));
    let (id, test) = start(&mut form, 0);
    assert_eq!(form.view(0).test_label, "正在测试…");
    assert!(!form.view(0).test_enabled);
    assert!(matches!(form.event(Event::StartTest(0)), Action::None));
    form.event(Event::Tested(0, id, backend.test(test).await));
    assert_eq!(form.view(0).result, "已连接，获取到 12 个模型");
    assert_eq!(form.view(0).test_label, "测试连接");
    assert!(matches!(form.event(Event::ToggleKey(0)), Action::Focus(Field::Key(0))));
    let view = form.view(0);
    assert!(view.key_enabled && view.masked && !view.test_enabled);
    assert_eq!((view.key, view.toggle, view.result), ("", "显示", ""));
    form.event(key(0));
    form.event(Event::ToggleKey(0));
    assert!(!form.view(0).masked);
    assert_eq!((form.view(0).key, form.view(0).toggle), ("draft", "隐藏"));
    form.event(Event::ToggleKey(0));
    assert!(form.view(0).masked);
    assert_eq!(form.view(0).toggle, "显示");
    assert_eq!(*backend.calls.borrow(), ["read", "test"]);
    assert!(matches!(form.event(Event::Cancel), Action::Close));
}

#[tokio::test]
async fn a_saved_key_cannot_be_tested_or_saved_with_another_host_or_port() {
    let backend = Fake::new(json!([stored(1), stored(2)]));
    let mut form = Form::open(&backend).await.unwrap();
    for change in [
        Event::Service(0, 1),
        Event::Address(0, "https://other".into()),
        Event::Address(0, "https://api.anthropic.com:443".into()),
        Event::Address(0, r"https://other\@api.anthropic.com".into()),
        Event::Address(0, "https:other/path://api.anthropic.com".into()),
    ] {
        form.event(change);
        let view = form.view(0);
        assert_eq!((view.key, view.toggle), ("", "显示"));
        assert!(view.key_enabled && view.masked && !view.test_enabled);
        assert!(matches!(form.event(Event::StartTest(0)), Action::None));
        check_error(&mut form, "请填写监督方 1 的密钥。", Field::Key(0));
    }
    form.event(Event::Address(0, "https://api.anthropic.com".into()));
    form.event(Event::Address(1, "https://other".into()));
    check_error(&mut form, "请填写监督方 2 的密钥。", Field::Key(1));
    assert!(matches!(form.event(Event::StartTest(1)), Action::None));
    assert_eq!(*backend.calls.borrow(), ["read"]);
}

#[tokio::test]
async fn returning_to_the_same_host_restores_the_saved_key_across_services_paths_and_case() {
    let backend = Fake::new(json!([stored(1)]));
    let mut form = Form::open(&backend).await.unwrap();
    form.event(Event::Service(0, 1));
    form.event(Event::ToggleKey(0));
    assert_eq!(form.view(0).toggle, "隐藏");
    for address in ["https://api.anthropic.com", "HTTPS://API.ANTHROPIC.COM/", "https://api.anthropic.com/relay/v1"] {
        form.event(Event::Address(0, address.into()));
        let view = form.view(0);
        assert_eq!((view.key, view.toggle), ("已保存（不显示）", "更换"));
        assert!(!view.key_enabled && view.test_enabled);
        let (id, test) = start(&mut form, 0);
        assert_eq!(test.kind, ProviderKind::Gemini);
        assert_eq!(test.base_url, address);
        assert!(test.key.is_none());
        form.event(Event::Tested(0, id, Ok(2)));
    }
    let Action::Save(plan) = form.event(Event::Save) else { panic!() };
    plan.execute(&backend).await.unwrap();
    assert_eq!(*backend.calls.borrow(), ["read", "connections", "delete 2"]);
}

#[tokio::test]
async fn a_draft_or_explicit_replacement_survives_returning_to_the_original_host() {
    let backend = Fake::new(json!([stored(1)]));
    let mut form = Form::open(&backend).await.unwrap();
    form.event(Event::Address(0, "https://other".into()));
    form.event(key(0));
    form.event(Event::Address(0, "https://api.anthropic.com".into()));
    assert_eq!((form.view(0).key, form.view(0).toggle), ("draft", "显示"));
    assert!(start(&mut form, 0).1.key.is_some_and(|k| k.0 == "draft"));

    let mut form = Form::open(&backend).await.unwrap();
    form.event(Event::ToggleKey(0));
    form.event(Event::Service(0, 1));
    form.event(Event::Service(0, 0));
    assert!(form.view(0).key_enabled && form.view(0).masked);
    check_error(&mut form, "请填写监督方 1 的密钥。", Field::Key(0));
}

#[tokio::test]
async fn service_choices_reset_the_address_and_only_unofficial_addresses_warn() {
    let mut form = Form::open(&Fake::new(json!([]))).await.unwrap();
    assert_eq!(services(0).collect::<Vec<_>>(), ["Anthropic（Claude）", "Google（Gemini）", "OpenAI 兼容接口"]);
    assert_eq!(services(1).last(), Some("不使用"));
    assert_eq!(form.view(0).address, "https://api.anthropic.com");
    assert_eq!(form.view(1).selection, 3);
    assert!(!form.view(1).fields_visible && !form.view(1).test_visible);
    form.event(Event::Address(0, "HTTPS://API.ANTHROPIC.COM///".into()));
    assert_eq!(form.view(0).warning, "");
    form.event(Event::Address(0, "https://example.org".into()));
    assert_eq!(form.view(0).warning, "对话内容会发送到这个地址，请确认它可信。");
    form.event(Event::Service(0, 1));
    assert_eq!((form.view(0).address, form.view(0).warning), ("https://generativelanguage.googleapis.com", ""));
    form.event(Event::Service(0, 2));
    assert_eq!((form.view(0).address, form.view(0).warning), ("", ""));
    form.event(key(0));
    assert!(!form.view(0).test_enabled);
    form.event(Event::Address(0, "https://api.anthropic.com".into()));
    assert_eq!(form.view(0).warning, WARNING);
    assert!(form.view(0).test_enabled);
}

#[tokio::test]
async fn following_mirrors_seat_one_without_disclosing_a_key_or_losing_the_second_draft() {
    let mut form = Form::open(&Fake::new(json!([]))).await.unwrap();
    form.event(Event::Follow(true));
    assert!(form.view(1).fields_visible);
    assert_eq!(form.view(1).selection, 0);
    form.event(Event::Follow(false));
    assert_eq!(form.view(1).selection, 3);
    form.event(Event::Service(1, 1));
    form.event(Event::Address(1, "https://two".into()));
    form.event(key(1));
    form.event(Event::Follow(true));
    form.event(Event::Service(0, 2));
    form.event(Event::Address(0, "https://one".into()));
    form.event(Event::Service(1, 0));
    let view = form.view(1);
    assert_eq!((view.selection, view.address, view.key), (2, "https://one", ""));
    assert!(!view.service_enabled && !view.address_enabled && !view.key_enabled && !view.toggle_visible && !view.test_visible);
    form.event(Event::Follow(false));
    let view = form.view(1);
    assert_eq!((view.selection, view.address, view.key), (1, "https://two", "draft"));
    assert!(view.service_enabled && view.address_enabled && view.key_enabled && view.test_enabled);
}

#[tokio::test]
async fn a_shared_key_reported_by_the_worker_does_not_belong_to_seat_two() {
    let mut shared = stored(2);
    shared["shares_seat1_connection"] = json!(true);
    let mut form = Form::open(&Fake::new(json!([stored(1), shared]))).await.unwrap();
    assert!(form.following);
    form.event(Event::Follow(false));
    check_error(&mut form, "请填写监督方 2 的密钥。", Field::Key(1));
}

#[tokio::test]
async fn edits_invalidate_completed_and_pending_tests_even_when_an_older_success_arrives_last() {
    let mut form = Form::open(&Fake::new(json!([]))).await.unwrap();
    form.event(key(0));
    let (first, _) = start(&mut form, 0);
    form.event(Event::Address(0, "https://other".into()));
    assert!(form.view(0).test_enabled);
    let (second, _) = start(&mut form, 0);
    form.event(Event::Tested(0, first, Ok(99)));
    assert_eq!((form.view(0).result, form.view(0).test_label), ("", "正在测试…"));
    form.event(Event::Tested(0, second, Err("密钥无效".into())));
    assert_eq!((form.view(0).result, form.view(0).address, form.view(0).key), ("密钥无效", "https://other", "draft"));
    assert!(matches!(form.event(Event::Save), Action::Confirm(_)));
    form.event(Event::Confirmed(false));
    form.event(Event::Key(0, Secret("new".into())));
    assert_eq!(form.view(0).result, "");
    let (third, _) = start(&mut form, 0);
    form.event(Event::Tested(0, third, Ok(4)));
    form.event(Event::Service(0, 1));
    assert_eq!(form.view(0).result, "");
    let (last, _) = start(&mut form, 0);
    form.event(Event::Tested(0, last, Ok(7)));
    assert!(matches!(form.event(Event::Save), Action::Save(_)));
}

#[tokio::test]
async fn validation_focuses_the_missing_or_invalid_field_before_confirmation() {
    let mut form = Form::open(&Fake::new(json!([]))).await.unwrap();
    check_error(&mut form, "请填写监督方 1 的密钥。", Field::Key(0));
    form.event(Event::Service(0, 2));
    check_error(&mut form, "请填写监督方 1 的地址。", Field::Address(0));
    form.event(key(0));
    form.event(Event::Address(0, "http://example.org".into()));
    check_error(&mut form, "监督方 1 的地址格式不对。请填以 https:// 开头的完整地址（本机地址可以用 http://）。", Field::Address(0));
    form.event(Event::Address(0, "http://localhost:8000".into()));
    form.event(Event::Service(1, 2));
    check_error(&mut form, "请填写监督方 2 的地址。", Field::Address(1));
    form.event(Event::Address(1, "bad".into()));
    check_error(&mut form, "请填写监督方 2 的密钥。", Field::Key(1));
    form.event(key(1));
    check_error(&mut form, "监督方 2 的地址格式不对。请填以 https:// 开头的完整地址（本机地址可以用 http://）。", Field::Address(1));
}

#[tokio::test]
async fn testing_and_saving_trim_pasted_values_without_changing_the_edits() {
    let backend = Fake::new(json!([stored(1)]));
    let mut form = Form::open(&backend).await.unwrap();
    let address = "  https://other/v1/ \t";
    form.event(Event::Address(0, address.into()));
    form.event(Event::Key(0, Secret(" draft ".into())));
    form.event(Event::Follow(true));
    let (id, test) = start(&mut form, 0);
    assert_eq!(test.base_url, "https://other/v1/");
    assert!(test.key.is_some_and(|k| k.0 == "draft"));
    form.event(Event::Tested(0, id, Ok(2)));
    let Action::Save(plan) = form.event(Event::Save) else { panic!() };
    plan.execute(&backend).await.unwrap();
    assert_eq!((form.view(0).address, form.view(0).key), (address, " draft "));
    backend.check_key(1, Some("draft"));
    for i in [0, 1] {
        assert_eq!(backend.params.borrow()["supervisors"][i]["base_url"], "https://other/v1/");
    }
}

#[tokio::test]
async fn unchanged_connections_need_no_confirmation_and_keep_their_original_proxies() {
    let backend = Fake::new(json!([stored(1), stored(2)]));
    let mut form = Form::open(&backend).await.unwrap();
    form.event(Event::Address(0, "https://other".into()));
    form.event(Event::Address(0, "https://api.anthropic.com".into()));
    let Action::Save(plan) = form.event(Event::Save) else { panic!() };
    plan.execute(&backend).await.unwrap();
    assert_eq!(*backend.calls.borrow(), ["read", "connections"]);
    for i in [0, 1] {
        assert_eq!(backend.params.borrow()["supervisors"][i]["proxy"], "http://proxy:8080");
    }
}

#[tokio::test]
async fn one_confirmation_covers_both_changed_seats_and_both_keys_precede_the_request() {
    let backend = Fake::new(json!([]));
    let mut form = Form::open(&backend).await.unwrap();
    form.event(key(0));
    form.event(Event::Service(1, 1));
    form.event(key(1));
    assert!(matches!(form.event(Event::Save), Action::Confirm("还没有测试连接，仍然保存吗？")));
    assert!(matches!(form.event(Event::Confirmed(false)), Action::None));
    assert!(!form.saving);
    assert_eq!(*backend.calls.borrow(), ["read"]);
    assert!(matches!(form.event(Event::Save), Action::Confirm(_)));
    let Action::Save(plan) = form.event(Event::Confirmed(true)) else { panic!() };
    assert!(matches!(form.event(Event::Cancel), Action::None));
    assert!(form.saving);
    assert!(matches!(form.event(Event::Saved(plan.execute(&backend).await)), Action::Close));
    assert_eq!(*backend.calls.borrow(), ["read", "get 1", "set 1", "get 2", "set 2", "connections"]);
    backend.check_key(1, Some("draft"));
    backend.check_key(2, Some("draft"));
}

#[tokio::test]
async fn only_an_acknowledged_switch_to_shared_or_disabled_deletes_the_old_key() {
    for follow in [true, false] {
        for fail in ["", "set 1", "connections", "delete 2"] {
            let mut backend = Fake::new(json!([stored(1), stored(2)]));
            backend.fail.push(fail);
            let mut form = Form::open(&backend).await.unwrap();
            form.event(Event::ToggleKey(0));
            form.event(key(0));
            form.event(if follow { Event::Follow(true) } else { Event::Service(1, 3) });
            assert!(matches!(form.event(Event::Save), Action::Confirm(_)));
            let Action::Save(plan) = form.event(Event::Confirmed(true)) else { panic!() };
            let action = form.event(Event::Saved(plan.execute(&backend).await));
            if fail.is_empty() {
                assert!(matches!(action, Action::Close));
            } else {
                assert!(matches!(action,Action::Error(s,None) if s == "没保存上：操作失败"));
                assert!(!form.saving);
                assert_eq!(form.view(0).key, "draft");
            }
            let sequence: &[&str] = match fail {
                "set 1" => &["read", "get 1", "set 1"],
                "connections" => &["read", "get 1", "set 1", "connections", "set 1"],
                _ => &["read", "get 1", "set 1", "connections", "delete 2"],
            };
            assert_eq!(*backend.calls.borrow(), sequence);
            backend.check_key(1, Some(if matches!(fail, "set 1" | "connections") { "old-1" } else { "draft" }));
            backend.check_key(2, (!fail.is_empty()).then_some("old-2"));
            if fail != "set 1" {
                let first =
                    json!({"seat":1,"kind":"anthropic","base_url":"https://api.anthropic.com","proxy":"http://proxy:8080","shares_seat1_connection":false});
                let second = if follow {
                    json!({"seat":2,"kind":"anthropic","base_url":"https://api.anthropic.com","proxy":"http://proxy:8080","shares_seat1_connection":true})
                } else {
                    json!({"seat":2,"kind":null})
                };
                assert_eq!(*backend.params.borrow(), json!({"supervisors":[first,second]}));
            }
        }
    }
}

#[tokio::test]
async fn failure_to_read_or_write_the_second_key_restores_only_the_first_key() {
    for fail in ["get 2", "set 2"] {
        let mut backend = Fake::new(json!([stored(1), stored(2)]));
        backend.fail.push(fail);
        let mut form = Form::open(&backend).await.unwrap();
        for i in 0..2 {
            form.event(Event::ToggleKey(i));
            form.event(key(i));
        }
        assert!(matches!(form.event(Event::Save), Action::Confirm(_)));
        let Action::Save(plan) = form.event(Event::Confirmed(true)) else { panic!() };
        let action = form.event(Event::Saved(plan.execute(&backend).await));
        assert!(matches!(action, Action::Error(s, None) if s == "没保存上：操作失败"));
        let mut expected = vec!["read", "get 1", "set 1", "get 2"];
        if fail == "set 2" {
            expected.push("set 2");
        }
        expected.push("set 1");
        assert_eq!(*backend.calls.borrow(), expected);
        backend.check_key(1, Some("old-1"));
        backend.check_key(2, Some("old-2"));
    }
}

#[tokio::test]
async fn a_rejected_save_removes_new_keys_and_reports_failed_restoration_without_skipping_other_seats() {
    for fail_restore in [false, true] {
        let mut backend = Fake::new(json!([stored(1)]));
        backend.fail.push("connections");
        if fail_restore {
            backend.fail.push("delete 2");
        }
        let mut form = Form::open(&backend).await.unwrap();
        form.event(Event::ToggleKey(0));
        form.event(key(0));
        form.event(Event::Service(1, 1));
        form.event(key(1));
        assert!(matches!(form.event(Event::Save), Action::Confirm(_)));
        let Action::Save(plan) = form.event(Event::Confirmed(true)) else { panic!() };
        let Action::Error(reason, None) = form.event(Event::Saved(plan.execute(&backend).await)) else { panic!() };
        let expected = if fail_restore {
            "没保存上：操作失败。原来的密钥也没能恢复，请重新填写密钥后再保存。"
        } else {
            "没保存上：操作失败"
        };
        assert_eq!(reason, expected);
        assert_eq!(*backend.calls.borrow(), ["read", "get 1", "set 1", "get 2", "set 2", "connections", "delete 2", "set 1"]);
        backend.check_key(1, Some("old-1"));
        backend.check_key(2, fail_restore.then_some("draft"));
    }
}

#[tokio::test]
async fn an_answer_only_applies_to_the_pending_confirmation() {
    let backend = Fake::new(json!([]));
    let mut form = Form::open(&backend).await.unwrap();
    assert!(matches!(form.event(Event::Confirmed(true)), Action::None));
    form.event(key(0));
    assert!(matches!(form.event(Event::Save), Action::Confirm(_)));
    form.event(Event::Confirmed(false));
    form.event(Event::Key(0, Secret::default()));
    assert!(matches!(form.event(Event::Confirmed(true)), Action::None));
    check_error(&mut form, "请填写监督方 1 的密钥。", Field::Key(0));
    assert_eq!(*backend.calls.borrow(), ["read"]);
}

#[test]
fn a_reason_that_ends_with_its_own_full_stop_is_not_given_a_second_one() {
    for reason in ["拒绝访问。", "Access is denied. ", "拒绝访问"] {
        let message = unrestored(reason);
        assert!(message.ends_with("。原来的密钥也没能恢复，请重新填写密钥后再保存。") && !message.contains("。。") && !message.contains(".。"), "{message}");
    }
}
