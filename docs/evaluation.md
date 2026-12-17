# 真实模型评测

用你自己的密钥，检查监督方在一段真实感的长对话里判断得准不准、花多少钱。

对话在 [`tests/evaluation/conversation.json`](../tests/evaluation/conversation.json)：44 轮，一件连贯的任务，其中 10 轮 GPT 出了问题（忘了约束、前提不对、重复无效工作、没验完就说做完等），其余是正常推进，包括看起来像打转、其实有道理的排障。标注不会发给模型。

## 怎么跑

1. 把密钥各放进一个文件，只放密钥本身。
2. 写一份配置，例如 `eval.json`：

   ```json
   {
     "supervisors": [
       { "kind": "anthropic", "base_url": null, "key_file": "/path/one", "fast_model": "claude-haiku-5-5", "strong_model": "claude-opus-5-5", "proxy": null },
       { "kind": "gemini", "base_url": null, "key_file": "/path/two", "fast_model": "gemini-4-hydrogen", "strong_model": "gemini-4-carbon", "proxy": null }
     ],
     "arms": ["one", "two"],
     "budget_usd": 5.0
   }
   ```

   `one` 只用第一家，`two` 两家一起。`kind` 也可以是 `open_ai_compatible`，这时要写 `base_url`。

3. 先小跑几轮，再跑完整的：

   ```bash
   cargo fetch
   tools/evaluate.sh eval.json target/evaluation/try --turns 6
   tools/evaluate.sh eval.json
   ```

`budget_usd` 是所有组合计的上限，到了就停，已有结果照样写出来。它按公开价格估算，实际账单可能略有出入。

## 看结果

`report.md` 里是指标表、每一条漏报和误判的原文，以及花费。是否"指出了这个问题"靠关键词判断，模型换了说法可能被算成漏报，所以请把漏报逐条看一遍。每轮的原始记录在同目录的 `one.json` 和 `two.json`。
