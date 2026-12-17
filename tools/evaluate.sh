#!/usr/bin/env bash
set -euo pipefail

usage() {
    cat >&2 <<'HELP'
用法：tools/evaluate.sh <配置文件> [结果目录] [--turns N]
默认写入 target/evaluation/<时间>。--turns N 只运行前 N 轮，N 为正整数。
调用真实服务会产生费用，所有组共用 budget_usd。相对密钥路径从配置文件所在目录算起。
配置示例（只用一家时删除第二项，并将 arms 改成 ["one"]）：
{
  "supervisors": [
    {"kind":"anthropic","base_url":null,"key_file":"/path/one","fast_model":"claude-haiku-5-5","strong_model":"claude-opus-5-5","proxy":null},
    {"kind":"gemini","base_url":null,"key_file":"/path/two","fast_model":"gemini-4-hydrogen","strong_model":"gemini-4-carbon","proxy":null}
  ],
  "arms": ["one", "two"],
  "budget_usd": 5.0
}
HELP
    exit 2
}

[[ $# -gt 0 && -n $1 && $1 != --* ]] || usage
config=$1
shift
if [[ $# -gt 0 && $1 != --* ]]; then
    out=$1
    [[ -n $out ]] || usage
    shift
else
    out="target/evaluation/$(date +%Y%m%d-%H%M%S)"
fi
unset COLLAB_EVAL_TURNS
if (( $# )); then
    [[ $# == 2 && $1 == --turns && $2 =~ ^[1-9][0-9]*$ ]] || usage
    export COLLAB_EVAL_TURNS="$2"
fi

# Cargo runs the test from the package directory. Resolve the caller's paths first.
[[ $config == /* ]] || config="$PWD/$config"
[[ $out == /* ]] || out="$PWD/$out"
export COLLAB_EVAL_CONFIG="$config" COLLAB_EVAL_OUT="$out"
cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.."
cargo test --offline -p collab-worker --lib scenarios::evaluation::live -- --ignored --exact --nocapture
[[ -f $out/report.md ]] || { printf '没有生成报告。\n' >&2; exit 1; }
printf '报告已写入 %s/report.md\n' "$out"
