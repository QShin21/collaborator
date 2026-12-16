use super::*;
use collab_providers::transport::{Body, HttpRequest, HttpResponse, Transport, TransportError};
use collab_providers::{Connection, Provider};
use collab_supervision::model::BoxFuture;

async fn refused(bench: &Bench, method: &str, params: Value, code: &str, message: &str) {
    let before = bench.app.store.settings().unwrap();
    let error = bench.call(method, params).await.unwrap_err();
    assert_eq!((error.code.as_str(), error.message.as_str()), (code, message));
    assert_eq!(bench.app.store.settings().unwrap(), before);
}

#[tokio::test]
async fn settings_save_only_changes_and_zero_or_blank_removes_a_limit() {
    let bench = Bench::new(settings(1), Scripted::new());
    for (key, value) in [
        ("intensity", json!("economy")),
        ("intensity", json!("deep")),
        ("intensity", json!("standard")),
        ("auto_gate", json!(true)),
        ("auto_relay", json!(false)),
        ("notify_every_relay", json!(true)),
        // A real change on Windows would affect the user's sign-in settings.
        #[cfg(not(windows))]
        ("autostart", json!(false)),
        ("daily_budget_usd", json!(2.5)),
        ("thread_budget_usd", json!(0.25)),
        ("retention_days", json!(1)),
        ("retention_days", json!(3650)),
        ("periodic_review_turns", json!(1000)),
        ("periodic_review_turns", json!(0)),
        ("prices", json!([{"model":"claude-opus-5-5","input_per_mtok":2.0,"output_per_mtok":3.0}])),
        ("excluded_dirs", json!(["/work/private"])),
    ] {
        let patch = json!({(key):value});
        let saved = bench.update(patch.clone()).await;
        assert_eq!(saved["saved"], true, "{key}");
        assert_eq!(saved["settings"][key], value);
        assert_eq!(bench.update(patch).await, json!({"settings":saved["settings"]}));
    }
    let view = bench.update(json!({"daily_budget_usd":"  ", "thread_budget_usd":0, "excluded_dirs":[], "backfill_excluded":true})).await;
    assert_eq!(view["settings"]["daily_budget_usd"], Value::Null);
    assert_eq!(view["settings"]["thread_budget_usd"], Value::Null);
    assert_eq!(view["settings"]["excluded_dirs"], json!([]));
    assert_eq!(view["settings"]["price_table"][1], json!({"model":"claude-opus-5-5","known":true,"input_per_mtok":2.0,"output_per_mtok":3.0}));
    assert_eq!(bench.update(json!({"daily_budget_usd":" 3.25 "})).await["settings"]["daily_budget_usd"], 3.25);
    let view = bench.update(json!({"consent":{"agree":false}})).await;
    assert_eq!(view["settings"]["setup_complete"], false);
    refused(&bench, "home.settings_update", json!({"args":{"patch":{"consent_seat":1}}}), "bad_params", "请先在“开始”里确认发送范围").await;
    let agreed = bench.update(json!({"consent":{"agree":true,"include_existing_threads":true}})).await;
    assert_eq!(agreed["settings"]["setup_complete"], true);
    assert_eq!(agreed["settings"]["consent"]["include_existing_threads"], true);
}

#[tokio::test]
async fn invalid_settings_are_explained_and_nothing_is_saved() {
    let bench = Bench::new(settings(1), Scripted::new());
    refused(&bench, "home.settings_update", json!({}), "bad_params", "缺少要保存的设置").await;
    // Non-boolean opt-ins must never be taken for consent.
    for patch in [json!({"consent":{"agree":"true"}}), json!({"backfill_excluded":"true"})] {
        let unconfigured = Bench::new(Settings::default(), Scripted::new());
        let view = unconfigured.update(patch).await;
        assert_eq!(view["settings"]["consent"]["agreed"], false);
        assert!(view.get("saved").is_none());
    }
    for (patch, why) in [
        (json!({"daily_budget_usd":-1}), "预算要填大于 0 的数字"),
        (json!({"thread_budget_usd":"abc"}), "预算要填数字，单位是美元"),
        (json!({"retention_days":0}), "保留天数要填 1 到 3650 之间的整数"),
        (json!({"retention_days":3651}), "保留天数要填 1 到 3650 之间的整数"),
        (json!({"retention_days":1.5}), "保留天数要填 1 到 3650 之间的整数"),
        (json!({"periodic_review_turns":1001}), "例行检查的间隔要填 0 到 1000 之间的整数"),
        (json!({"intensity":"fast"}), "监督强度只有省钱、标准、深度三档"),
        (json!({"auto_gate":1}), "自动把关 要么开要么关"),
        (json!({"auto_relay":null}), "自动转达 要么开要么关"),
        (json!({"notify_every_relay":"no"}), "转达提醒 要么开要么关"),
        (json!({"autostart":3}), "随 Windows 登录启动 要么开要么关"),
        (json!({"prices":[{}]}), "价格表的格式不对"),
        (json!({"excluded_dirs":"a"}), "目录列表的格式不对"),
        (json!({"supervisors":{}}), "监督方的格式不对"),
        (json!({"supervisors":[{"seat":2}]}), "这个监督方还没有在密钥设置窗口里配置"),
        (json!({"consent_seat":3}), "没有这个监督方"),
        (json!({"auto_gate":true,"unknown":1}), "不认识的设置项：unknown"),
    ] {
        refused(&bench, "home.settings_update", json!({"args":{"patch":patch}}), "bad_params", why).await;
    }
}

#[tokio::test]
async fn sharing_a_connection_requires_distinct_strong_models_and_new_addresses_need_consent() {
    let bench = Bench::new(settings(1), Scripted::new());
    bench.keys(&[1]);
    for (entry, why) in [
        (json!({"seat":0}), "监督方只有 1 和 2"),
        (json!({"seat":3}), "监督方只有 1 和 2"),
        (json!({"seat":1}), "监督方 1 不能不用"),
        (json!({"seat":2,"kind":"gemini","base_url":"  "}), "服务地址不能空着"),
    ] {
        refused(&bench, "settings.connections", json!({"supervisors":[entry]}), "bad_params", why).await;
    }
    let shared = bench.connect(json!([{"seat":2,"kind":"anthropic","shares_seat1_connection":true}])).await;
    let second = &shared["supervisors"][1];
    assert_eq!(second["base_url"], "https://api.anthropic.com");
    assert_eq!(second["has_key"], true);
    assert_eq!(second["state"], "needs_models");
    let patch = json!({"supervisors":[{"seat":2,"fast_model":"fast","strong_model":"claude-opus-5-5"}]});
    refused(
        &bench,
        "home.settings_update",
        json!({"args":{"patch":patch}}),
        "bad_params",
        "两个监督方选择了相同的模型。请选择不同的模型，或只保留一位监督方。",
    )
    .await;
    let chosen = bench.update(json!({"supervisors":[{"seat":2,"fast_model":"fast","strong_model":"strong"}]})).await;
    assert_eq!(chosen["settings"]["supervisors"][1]["state"], "needs_consent");
    assert_eq!(bench.update(json!({"consent_seat":2})).await["settings"]["supervisors"][1]["state"], "ready");
    let moved = bench.connect(json!([{"seat":1,"kind":"anthropic","base_url":"https://new.example/"}])).await;
    for seat in moved["supervisors"].as_array().unwrap() {
        assert_eq!(seat["base_url"], "https://new.example");
        assert_eq!(seat["state"], "needs_consent");
    }
    assert_eq!(bench.connect(json!([{"seat":2}])).await["supervisors"].as_array().unwrap().len(), 1);
}

struct Listing(Option<Vec<u8>>);

impl Body for Listing {
    fn chunk(&mut self) -> BoxFuture<'_, Result<Option<Vec<u8>>, TransportError>> {
        Box::pin(async { Ok(self.0.take()) })
    }
}

impl Transport for Listing {
    fn send(&self, request: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async move {
            assert_eq!(request.method, "GET");
            assert_eq!(request.url, "https://api.anthropic.com/v1/models?limit=1000");
            if self.0.is_none() {
                return Err(TransportError::Connect("offline".into()));
            }
            Ok(HttpResponse { status: 200, headers: vec![], body: Box::new(Listing(self.0.clone())) })
        })
    }
}

#[tokio::test]
async fn model_choices_report_connection_failures_and_recommend_only_listed_models() {
    let config = settings(1);
    let bench = Bench::new(config.clone(), Scripted::new());
    let args = json!({"args":{"seat":1}});
    refused(&bench, "home.models", json!({"args":{"seat":2}}), "not_found", "这个监督方还没有设置。").await;
    refused(&bench, "home.models", args.clone(), "no_key", "连接失败：没有保存密钥").await;
    bench.keys(&[1]);
    let install = |data: Option<Value>| {
        let connection =
            Connection { kind: ProviderKind::Anthropic, base_url: "https://api.anthropic.com".into(), api_key: "a-key-for-tests".into(), proxy: None };
        let key = format!("anthropic|{}||{}", connection.base_url, collab_core::util::fingerprint(&connection.api_key));
        let transport = Listing(data.map(|body| body.to_string().into_bytes()));
        let provider = Arc::new(Provider::with_transport(connection, Arc::new(transport)).unwrap());
        lock(&bench.app.providers).insert(key, provider.clone());
        assert!(Arc::ptr_eq(&provider, &bench.app.provider(&config, 1).unwrap()));
    };
    install(None);
    refused(&bench, "home.models", args.clone(), "network", "连接失败：地址连不上（检查网络或代理）").await;
    install(Some(json!({"data":[{"id":"claude-haiku-5-5","display_name":"Haiku","max_input_tokens":8000}]})));
    assert_eq!(
        bench.call("home.models", args.clone()).await.unwrap(),
        json!({
            "seat":1,"count":1,"status":"已连接，获取到 1 个模型",
            "models":[{"id":"claude-haiku-5-5","display_name":"Haiku","context_tokens":8000,"max_output_tokens":null,"deprecated":false}],
            "recommended":{"fast":"claude-haiku-5-5","strong":null}
        })
    );
    install(Some(json!({"data":[{"id":"claude-haiku-5-5"},{"id":"claude-opus-5-5"}]})));
    assert_eq!(bench.call("home.models", args).await.unwrap()["recommended"], json!({"fast":"claude-haiku-5-5","strong":"claude-opus-5-5"}));
}

#[tokio::test]
async fn overview_orders_conversations_and_health_counts_pending_events_and_reviews() {
    let bench = Bench::new(Settings { daily_budget_usd: Some(10.0), ..settings(1) }, drifting());
    assert_eq!(bench.call("home.overview", json!({})).await.unwrap()["threads"], json!([]));
    Talk::new(&bench, "old").turn("开始", vec![said("第一步")]).await;
    let mut recent = Talk::new(&bench, "recent");
    recent.cwd = Some("/work/recent".into());
    recent.turn("实现导入", vec![said("改索引")]).await;
    let store = &bench.app.store;
    let (old, new) = (store.spend_thread("old").unwrap(), store.spend_thread("recent").unwrap());
    assert!(new > old && old > 0.0);
    let view = bench.call("home.overview", json!({})).await.unwrap();
    let threads = view["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2);
    for (row, cwd, verdict, label, cost) in
        [(&threads[0], "/work/recent", "maybe_off", "可能偏离", new), (&threads[1], "/work/orders", "on_track", "方向正常", old)]
    {
        assert_eq!(row["cwd"], cwd);
        assert_eq!(row["verdict"], verdict);
        assert_eq!(row["verdict_label"], label);
        assert_eq!(row["cost_usd"], cost);
    }
    assert_eq!(view["budget"]["daily_cap_usd"], 10.0);
    assert!((view["budget"]["today_usd"].as_f64().unwrap() - new - old).abs() < 1e-10);
    assert_eq!(view["budget"]["used_up"], false);
    let event = HookEnvelope {
        thread_id: "recent".into(),
        session_id: None,
        received_at_ms: now_ms(),
        delivery: Delivery::McpTool,
        agent_id: None,
        event: recent.begin("继续"),
    };
    collab_ipc::pending::write(&bench.app.paths.pending_dir(), &event, &json!({})).unwrap();
    let round = store.add_round("recent", "review", "manual", 2, 0, "", now_ms()).unwrap();
    let health = bench.call("health", json!({})).await.unwrap();
    assert_eq!(health["database"], json!({"threads":2,"schema":store.schema_version().unwrap(),"bytes":store.size_bytes().unwrap()}));
    assert_eq!(health["pending_events"], 1);
    assert_eq!(health["unfinished_rounds"], 1);
    store.finish_round(round, s::ROUND_FAILED, "", &json!({}), now_ms()).unwrap();
    assert_eq!(bench.call("health", json!({})).await.unwrap()["unfinished_rounds"], 0);
}
