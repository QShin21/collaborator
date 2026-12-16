//! The view borrows the draft. Only an explicit test or save can take a copy of a key.

use collab_core::settings::host_of;
use collab_ipc::IpcError;
use collab_providers::{Connection, Provider, ProviderError, ProviderKind};
use serde::Deserialize;
use serde_json::{Value, json};

pub const UNAVAILABLE: &str = "Collaborator 的后台进程没有运行，暂时无法读取和保存设置。";
pub const CONFIRM: &str = "还没有测试连接，仍然保存吗？";
const WARNING: &str = "对话内容会发送到这个地址，请确认它可信。";
const SAVED: &str = "已保存（不显示）";
const SERVICES: [Option<ProviderKind>; 4] = [Some(ProviderKind::Anthropic), Some(ProviderKind::Gemini), Some(ProviderKind::OpenAiCompatible), None];

pub fn services(index: usize) -> impl Iterator<Item = &'static str> {
    SERVICES.into_iter().take(3 + index).map(|kind| kind.map_or("不使用", ProviderKind::label))
}

// Deliberately no Debug or Serialize. A dropped draft, including one replaced by a keystroke,
// should not leave its bytes in the allocator.
#[derive(Clone, Default, PartialEq)]
pub struct Secret(pub String);

impl Drop for Secret {
    fn drop(&mut self) {
        let mut bytes = std::mem::take(&mut self.0).into_bytes();
        bytes.fill(0);
        std::hint::black_box(&bytes);
    }
}

pub trait Backend {
    async fn read(&self) -> Result<Value, IpcError>;
    async fn test(&self, request: Test) -> Result<usize, String>;
    fn get_key(&self, seat: u8) -> Result<Option<Secret>, String>;
    fn set_key(&self, seat: u8, key: &str) -> Result<(), String>;
    async fn connections(&self, params: Value) -> Result<(), String>;
    fn delete_key(&self, seat: u8) -> Result<(), String>;
}

pub struct Test {
    pub seat: u8,
    pub kind: ProviderKind,
    pub base_url: String,
    pub proxy: Option<String>,
    pub key: Option<Secret>,
}

pub struct Plan {
    keys: [Option<Secret>; 2],
    params: Value,
    delete_second: bool,
}

impl Plan {
    pub async fn execute(self, backend: &impl Backend) -> Result<(), String> {
        // The worker can use a new connection immediately. Keep the previous keys only
        // until it acknowledges the switch, and undo only writes that actually succeeded.
        let mut previous = Vec::new();
        let result = async {
            for (i, key) in self.keys.into_iter().enumerate() {
                if let Some(key) = key {
                    let seat = i as u8 + 1;
                    let old = backend.get_key(seat)?;
                    backend.set_key(seat, &key.0)?;
                    previous.push((seat, old));
                }
            }
            backend.connections(self.params).await
        }
        .await;
        if let Err(reason) = result {
            let mut failed = false;
            for (seat, old) in previous.into_iter().rev() {
                let restored = match old {
                    Some(key) => backend.set_key(seat, &key.0),
                    None => backend.delete_key(seat),
                };
                failed |= restored.is_err();
            }
            return Err(if failed { unrestored(&reason) } else { reason });
        }
        drop(previous);
        if self.delete_second {
            backend.delete_key(2)?;
        }
        Ok(())
    }
}

pub enum Event {
    Service(usize, usize),
    Address(usize, String),
    Key(usize, Secret),
    ToggleKey(usize),
    Follow(bool),
    StartTest(usize),
    Tested(usize, u64, Result<usize, String>),
    Save,
    Confirmed(bool),
    Saved(Result<(), String>),
    Cancel,
}

#[derive(Debug, PartialEq)]
pub enum Field {
    Address(usize),
    Key(usize),
}

pub enum Action {
    None,
    Focus(Field),
    Error(String, Option<Field>),
    Test(u64, Test),
    Confirm(&'static str),
    Save(Plan),
    Close,
}

#[derive(Deserialize)]
struct SettingsRow {
    seat: u8,
    kind: ProviderKind,
    base_url: String,
    shares_seat1_connection: bool,
    proxy: Option<String>,
    has_key: bool,
}

enum Status {
    Idle,
    Testing(u64),
    Passed(String),
    Failed(String),
}

struct Row {
    original: Option<SettingsRow>,
    kind: Option<ProviderKind>,
    address: String,
    // None means the user has not replaced the stored credential. It can only be
    // used on its original host. Even an empty explicit replacement takes precedence.
    key: Option<Secret>,
    revealed: bool,
    status: Status,
}

/// The reason a save failed, when the keys it had replaced could not be put back either.
/// System messages often end with their own full stop.
fn unrestored(reason: &str) -> String {
    format!("{}。原来的密钥也没能恢复，请重新填写密钥后再保存。", reason.trim_end_matches(['。', '.', ' ']))
}

fn default_address(kind: Option<ProviderKind>) -> String {
    kind.and_then(ProviderKind::default_base_url).unwrap_or_default().into()
}

fn credential_host(address: &str) -> Option<String> {
    // host_of is a display helper. Don't trust ambiguous authorities that a URL
    // parser can treat as paths (e.g. a backslash before an @ sign).
    let (scheme, rest) = address.trim().split_once("://")?;
    if !(scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")) || rest.split('/').next()?.contains(['\\', '@']) {
        return None;
    }
    let host = host_of(address);
    (!host.is_empty()).then_some(host)
}

impl Row {
    fn new(kind: Option<ProviderKind>) -> Self {
        Self { original: None, kind, address: default_address(kind), key: Some(Secret::default()), revealed: false, status: Status::Idle }
    }

    fn proxy(&self) -> Option<String> {
        self.original.as_ref().and_then(|row| row.proxy.clone())
    }

    fn uses_saved_key(&self) -> bool {
        let (None, Some(original)) = (&self.key, &self.original) else { return false };
        credential_host(&original.base_url).is_some_and(|host| credential_host(&self.address) == Some(host))
    }

    fn has_key(&self) -> bool {
        self.key.as_ref().map_or_else(|| self.uses_saved_key(), |k| !k.0.trim().is_empty())
    }

    fn draft_key(&self) -> Option<Secret> {
        self.key.as_ref().map(|k| Secret(k.0.trim().into()))
    }

    fn set_address(&mut self, address: String) {
        self.address = address;
        self.status = Status::Idle;
        if self.key.is_none() {
            self.revealed = false;
        }
    }

    fn needs_confirmation(&self) -> bool {
        !matches!(self.status, Status::Passed(_))
            && self.original.as_ref().is_none_or(|original| {
                original.shares_seat1_connection || Some(original.kind) != self.kind || original.base_url != self.address || self.key.is_some()
            })
    }

    fn validate(&self, i: usize, kind: ProviderKind) -> Result<(), (String, Field)> {
        let seat = i + 1;
        if self.address.trim().is_empty() {
            return Err((format!("请填写监督方 {seat} 的地址。"), Field::Address(i)));
        }
        if !self.has_key() {
            return Err((format!("请填写监督方 {seat} 的密钥。"), Field::Key(i)));
        }
        // Use the adapter's exact URL policy without ever loading the real credential.
        let connection = Connection { kind, base_url: self.address.trim().into(), api_key: "placeholder".into(), proxy: None };
        if let Err(ProviderError::Config(_)) = Provider::new(connection) {
            return Err((format!("监督方 {seat} 的地址格式不对。请填以 https:// 开头的完整地址（本机地址可以用 http://）。"), Field::Address(i)));
        }
        Ok(())
    }
}

pub struct Form {
    rows: [Row; 2],
    pub following: bool,
    sequence: u64,
    confirming: bool,
    pub saving: bool,
}

pub struct View<'a> {
    pub selection: usize,
    pub service_enabled: bool,
    pub fields_visible: bool,
    pub address: &'a str,
    pub address_enabled: bool,
    pub warning: &'static str,
    pub key: &'a str,
    pub key_enabled: bool,
    pub masked: bool,
    pub toggle: &'static str,
    pub toggle_visible: bool,
    pub test_visible: bool,
    pub test_enabled: bool,
    pub test_label: &'static str,
    pub result: &'a str,
}

impl Form {
    pub async fn open(backend: &impl Backend) -> Result<Self, String> {
        let reply = backend.read().await.map_err(|error| match error {
            IpcError::VersionMismatch { .. } => format!("{error}。"),
            _ => UNAVAILABLE.into(),
        })?;
        let settings: Vec<SettingsRow> = serde_json::from_value(reply["settings"]["supervisors"].clone()).map_err(|_| UNAVAILABLE.to_string())?;
        let mut form = Self { rows: [Row::new(SERVICES[0]), Row::new(None)], following: false, sequence: 0, confirming: false, saving: false };
        for entry in settings {
            let i = match entry.seat {
                1 if !entry.shares_seat1_connection => 0,
                2 => 1,
                _ => return Err(UNAVAILABLE.into()),
            };
            let row = &mut form.rows[i];
            if row.original.is_some() || entry.base_url.contains(['\0', '\r', '\n']) {
                return Err(UNAVAILABLE.into());
            }
            row.kind = Some(entry.kind);
            row.address.clone_from(&entry.base_url);
            // The worker reports the owner's has_key for shared connections, not a key for seat 2.
            if entry.shares_seat1_connection {
                form.following = true;
            } else if entry.has_key {
                row.key = None;
            }
            row.original = Some(entry);
        }
        Ok(form)
    }

    fn follows(&self, i: usize) -> bool {
        i == 1 && self.following
    }

    pub fn view(&self, i: usize) -> View<'_> {
        let shared = self.follows(i);
        let row = &self.rows[if shared { 0 } else { i }];
        let address = row.address.trim();
        let official = row.kind.and_then(ProviderKind::default_base_url);
        let warn = !address.is_empty() && !official.is_some_and(|url| url.eq_ignore_ascii_case(address.trim_end_matches('/')));
        let editable = !shared && !self.saving;
        let active = row.kind.is_some();
        let independent = active && !shared;
        let testing = matches!(row.status, Status::Testing(_));
        let saved = row.uses_saved_key();
        View {
            selection: SERVICES.iter().position(|k| *k == row.kind).unwrap_or(0),
            service_enabled: editable,
            fields_visible: active,
            address: &row.address,
            address_enabled: active && editable,
            warning: if warn && active { WARNING } else { "" },
            key: if !independent {
                ""
            } else if saved {
                SAVED
            } else {
                row.key.as_ref().map_or("", |k| &k.0)
            },
            key_enabled: active && editable && !saved,
            masked: independent && !saved && !row.revealed,
            toggle: if saved {
                "更换"
            } else if row.revealed {
                "隐藏"
            } else {
                "显示"
            },
            toggle_visible: independent,
            test_visible: independent,
            test_enabled: active && editable && !testing && !address.is_empty() && row.has_key(),
            test_label: if testing { "正在测试…" } else { "测试连接" },
            result: match &row.status {
                Status::Passed(s) | Status::Failed(s) if independent => s,
                _ => "",
            },
        }
    }

    pub fn event(&mut self, event: Event) -> Action {
        if let Event::Confirmed(answer) = event {
            return if std::mem::take(&mut self.confirming) && answer { self.save() } else { Action::None };
        }
        if self.confirming || self.saving && !matches!(event, Event::Saved(_) | Event::Tested(..)) {
            return Action::None;
        }
        match event {
            Event::Service(i, selection) if self.view(i).service_enabled => {
                let Some(&kind) = SERVICES.get(selection) else { return Action::None };
                let row = &mut self.rows[i];
                if kind != row.kind && (i == 1 || kind.is_some()) {
                    row.kind = kind;
                    row.set_address(default_address(kind));
                }
            }
            Event::Address(i, text) if self.view(i).address_enabled => {
                let row = &mut self.rows[i];
                if row.address != text {
                    row.set_address(text);
                }
            }
            Event::Key(i, key) if self.view(i).key_enabled => {
                let row = &mut self.rows[i];
                if row.key.as_ref() != Some(&key) {
                    row.key = Some(key);
                    row.status = Status::Idle;
                }
            }
            Event::ToggleKey(i) if self.view(i).toggle_visible => {
                let row = &mut self.rows[i];
                if row.uses_saved_key() {
                    row.key = Some(Secret::default());
                    row.status = Status::Idle;
                    return Action::Focus(Field::Key(i));
                }
                row.revealed = !row.revealed;
            }
            Event::Follow(follow) if follow != self.following => {
                self.following = follow;
                self.rows[1].status = Status::Idle;
            }
            Event::StartTest(i) if self.view(i).test_enabled => {
                let row = &mut self.rows[i];
                let Some(kind) = row.kind else { return Action::None };
                self.sequence += 1;
                row.status = Status::Testing(self.sequence);
                let request = Test { seat: i as u8 + 1, kind, base_url: row.address.trim().into(), proxy: row.proxy(), key: row.draft_key() };
                return Action::Test(self.sequence, request);
            }
            Event::Tested(i, id, result) if matches!(self.rows[i].status, Status::Testing(pending) if pending == id) => {
                self.rows[i].status = match result {
                    Ok(n) => Status::Passed(format!("已连接，获取到 {n} 个模型")),
                    Err(reason) => Status::Failed(reason),
                };
            }
            Event::Save => {
                let mut ask = false;
                for (i, row) in self.rows.iter().enumerate() {
                    if let Some(kind) = row.kind
                        && !self.follows(i)
                    {
                        if let Err((message, field)) = row.validate(i, kind) {
                            return Action::Error(message, Some(field));
                        }
                        ask |= row.needs_confirmation();
                    }
                }
                if ask {
                    self.confirming = true;
                    return Action::Confirm(CONFIRM);
                }
                return self.save();
            }
            Event::Saved(result) if self.saving => {
                self.saving = false;
                return match result {
                    Ok(()) => Action::Close,
                    Err(e) => Action::Error(format!("没保存上：{e}"), None),
                };
            }
            Event::Cancel => return Action::Close,
            _ => {}
        }
        Action::None
    }

    fn save(&mut self) -> Action {
        let mut keys = [None, None];
        let mut supervisors = Vec::new();
        for (i, row) in self.rows.iter().enumerate() {
            let shared = self.follows(i);
            let source = if shared { &self.rows[0] } else { row };
            if let Some(kind) = source.kind {
                supervisors.push(json!({"seat":i+1, "kind":kind, "base_url":source.address.trim(), "shares_seat1_connection":shared, "proxy":row.proxy()}));
                if !shared {
                    keys[i] = row.draft_key();
                }
            } else {
                supervisors.push(json!({"seat":i+1, "kind":null}));
            }
        }
        self.saving = true;
        Action::Save(Plan { keys, params: json!({"supervisors":supervisors}), delete_second: self.following || self.rows[1].kind.is_none() })
    }
}

#[cfg(test)]
mod tests;
