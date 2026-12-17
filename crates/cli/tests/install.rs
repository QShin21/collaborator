#![cfg(unix)]

use collab_cli::record;
use collab_platform::{
    Paths,
    creds::{self, CredentialStore, FileStore},
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const FAKE: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "$*" >> "$0.log"
if [ "$1" = --version ]; then
    echo 'codex-cli 0.178.0'
    exit 0
fi
cd "$CODEX_HOME"
case "$*" in
  'plugin marketplace add '*) test -f "$4/.agents/plugins/marketplace.json"; touch source ;;
  'plugin marketplace remove collaborator-local') rm -f source ;;
  'plugin add collaborator@collaborator-local') test -f source; touch installed ;;
  'plugin remove collaborator@collaborator-local') rm -f installed ;;
  'plugin list --json --marketplace collaborator-local')
    if [ -f installed ]; then
      echo '{"installed":[{"pluginId":"collaborator@collaborator-local","installed":true,"enabled":true,"version":"VERSION"}]}'
    else
      echo '{"installed":[]}'
    fi ;;
  *) exit 2 ;;
esac
"#;

struct Fixture {
    temp: tempfile::TempDir,
    paths: Paths,
    programs: PathBuf,
    codex: PathBuf,
    keys: FileStore,
}

/// Written by another process: a child that a parallel test starts at the wrong moment inherits
/// our open files for an instant, and a program that is open for writing cannot be run.
fn write_script(path: &Path, text: &str) {
    let mut sh = Command::new("sh").args(["-c", r#"cat > "$0" && chmod 755 "$0""#]).arg(path).stdin(Stdio::piped()).spawn().unwrap();
    sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success());
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let paths = Paths::at(temp.path().join("data dir"));
        let programs = temp.path().join("program files");
        let codex = temp.path().join("fake-codex");
        write_script(&codex, &FAKE.replace("VERSION", env!("CARGO_PKG_VERSION")));
        let keys = FileStore::new(paths.data_dir().join("dev-credentials.json"));
        Self { temp, paths, programs, codex, keys }
    }

    fn run(&self, args: &[&str], answer: &str, exit: i32) -> String {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_collaborator"));
        cmd.env(creds::STORE_ENV, "file").args(args).arg("--program-dir").arg(&self.programs).arg("--data-dir").arg(self.paths.data_dir());
        if args[0] == "install" {
            cmd.arg("--codex").arg(&self.codex).arg("--codex-home").arg(self.temp.path());
        }
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(answer.as_bytes()).unwrap();
        let result = child.wait_with_output().unwrap();
        assert_eq!(result.status.code(), Some(exit), "{result:?}");
        assert!(result.stderr.is_empty(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    }

    fn calls(&self) -> String {
        fs::read_to_string(self.codex.with_extension("log")).unwrap()
    }

    fn installed() -> Self {
        let f = Self::new();
        f.run(&["install"], "", 0);
        for seat in [1, 2] {
            f.keys.set(&creds::key_name(seat), "fixture").unwrap();
        }
        fs::write(f.paths.db(), "keep").unwrap();
        f
    }

    fn check_removed(&self) {
        assert!(!self.programs.exists());
        assert!(!self.paths.market_dir().exists());
        assert_eq!(record::read(&self.paths), None);
        for seat in [1, 2] {
            assert_eq!(self.keys.get(&creds::key_name(seat)).unwrap(), None);
        }
        assert!(self.calls().ends_with("--version\nplugin remove collaborator@collaborator-local\nplugin marketplace remove collaborator-local\nplugin list --json --marketplace collaborator-local\n"));
    }
}

#[test]
fn a_fresh_install_registers_and_verifies_the_plugin_and_prints_the_final_instructions() {
    let f = Fixture::new();
    let text = f.run(&["install"], "", 0);
    let dir = f.programs.display();
    assert_eq!(
        text,
        format!(
            r#"Collaborator 安装
[1/4] 复制程序到 {dir} ... 完成
[2/4] 查找 ChatGPT 桌面应用自带的 codex ... 找到 0.178.0
[3/4] 注册插件来源并安装插件 ... 完成
[4/4] 检查安装结果 ... 通过

程序已安装，监督尚未开启。

请在 ChatGPT 桌面应用中完成以下步骤：

  1. 完全退出并重新打开应用，确认 Collaborator 插件已启用。
  2. 【必做】审阅并信任 Collaborator 的 5 个钩子。
     点击输入框附近的"Review hooks"，或打开"设置 > Hooks"。
     未完成审阅时，Collaborator 无法接收对话内容。
  3. 从左侧导航打开 Collaborator，完成首次设置。

插件更新后，如果钩子显示"已修改"，请重新审阅。

排查问题： "{dir}/collaborator" doctor
卸载：     "{dir}/collaborator" uninstall
"#
        )
    );
    assert_eq!(
        f.calls(),
        format!(
            "--version
plugin remove collaborator@collaborator-local
plugin marketplace remove collaborator-local
plugin marketplace add {}
plugin add collaborator@collaborator-local
plugin list --json --marketplace collaborator-local
",
            f.paths.market_dir().display()
        )
    );
    let record = record::read(&f.paths).unwrap();
    assert_eq!(record.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(record.program_dir, f.programs);
    assert_eq!(record.codex_path, Some(f.codex));
    assert_eq!(record.codex_home.as_deref(), Some(f.temp.path()));
    assert_eq!(record.hooks, "mcp_tool");
    assert!(record.installed_ms > 0);
    for name in ["collaborator", "collaboratorw"] {
        assert!(f.programs.join(name).is_file());
    }
    for file in [".codex-plugin/plugin.json", "hooks/hooks.json", ".mcp.json", "bin/collaborator"] {
        assert!(f.paths.market_dir().join("plugins/collaborator").join(file).is_file());
    }
}

#[test]
fn a_missing_explicit_codex_stops_at_step_two_and_keeps_the_programs() {
    let f = Fixture::new();
    fs::remove_file(&f.codex).unwrap();
    assert_eq!(
        f.run(&["install"], "", 1),
        format!(
            "Collaborator 安装
[1/4] 复制程序到 {} ... 完成
[2/4] 查找 ChatGPT 桌面应用自带的 codex ... 失败
没有找到 codex。请先安装并至少打开过一次 ChatGPT 桌面应用，然后重新运行安装。
已经复制的程序文件没有删除，重新运行安装会接着做。
",
            f.programs.display()
        )
    );
    assert!(f.programs.join("collaboratorw").is_file());
    assert!(!f.paths.market_dir().exists());
    assert_eq!(record::read(&f.paths), None);
}

#[test]
fn installing_twice_replaces_both_old_programs() {
    let f = Fixture::new();
    let text = f.run(&["install"], "", 0);
    for name in ["collaborator", "collaboratorw"] {
        fs::write(f.programs.join(name), "old").unwrap();
    }
    assert_eq!(f.run(&["install"], "", 0), text);
    for (name, source) in [("collaborator", env!("CARGO_BIN_EXE_collaborator")), ("collaboratorw", env!("CARGO_BIN_EXE_collaboratorw"))] {
        assert_eq!(fs::metadata(f.programs.join(name)).unwrap().len(), fs::metadata(source).unwrap().len());
        assert_eq!(fs::read(f.programs.join(format!("{name}.previous"))).unwrap(), b"old");
    }
}

#[test]
fn pressing_enter_uninstalls_and_keeps_local_history() {
    let f = Fixture::installed();
    let text = f.run(&["uninstall"], "\n", 0);
    assert!(text.contains("继续卸载并保留本机数据？[Y/n] "));
    f.check_removed();
    assert_eq!(fs::read(f.paths.db()).unwrap(), b"keep");
}

#[test]
fn pressing_enter_for_purge_cancels_before_any_changes() {
    let f = Fixture::installed();
    let calls = f.calls();
    let record = record::read(&f.paths).unwrap();
    assert!(f.run(&["uninstall", "--purge"], "\n", 1).ends_with("继续卸载并删除全部本机数据？[y/N] 已取消，没有做任何改动。\n"));
    assert_eq!(record::read(&f.paths), Some(record));
    assert_eq!(f.calls(), calls);
    assert!(f.paths.market_dir().is_dir());
    assert_eq!(fs::read(f.paths.db()).unwrap(), b"keep");
    for seat in [1, 2] {
        assert_eq!(f.keys.get(&creds::key_name(seat)).unwrap().as_deref(), Some("fixture"));
    }
    assert!(f.programs.join("collaborator").is_file());
    assert!(f.programs.join("collaboratorw").is_file());
}

#[test]
fn yes_skips_both_questions_and_only_purge_deletes_local_data() {
    for purge in [false, true] {
        let f = Fixture::installed();
        let mut args = vec!["uninstall", "--yes"];
        if purge {
            args.push("--purge");
        }
        let text = f.run(&args, "", 0);
        assert!(!text.contains("继续卸载"));
        f.check_removed();
        assert_eq!(f.paths.data_dir().exists(), !purge);
    }
}

#[test]
fn an_unrecognizable_plugin_listing_is_a_query_error() {
    let f = Fixture::new();
    write_script(&f.codex, "#!/bin/sh\necho '{\"installed\":false}'\n");
    let codex = collab_cli::codexcli::Codex { path: f.codex, version: "0.178.0".into(), home: Some(f.temp.path().into()) };
    assert_eq!(codex.plugin_status(), Err("插件列表的格式不对".into()));
}
