# Claude Code CLI 實測紀錄

環境：macOS arm64、Claude Code 2.1.357、Team 方案訂閱登入、model `haiku`，2026-12-23。Windows 與 Linux 尚未測試。

重跑：`python3 spikes/claude-cli/probe.py <case>...`（會使用你的方案用量）

| 案例 | 結果 |
|---|---|
| `stdin`：含引號、`&`、`$()`、`%PATH%`、中文、emoji、換行 | session 紀錄中的內容與原文完全相同 |
| `session`：`--session-id` 後以 `--resume` 延續 | 記得前文，session ID 不變 |
| `session`：延續不存在的 session | exit 1，`is_error: true`，訊息為 `No conversation found with session ID` |
| `allow` / `deny` | 各詢問一次；允許後檔案建立，拒絕後未建立且 `permission_denials` 為 1 |
| `bypass-control`：設定為 `bypassPermissions`，未指定模式 | **不詢問，直接執行** |
| `bypass-overridden`：同上，加上 `--permission-mode manual` | 會詢問，拒絕後未執行 |
| `bypass-project`：由專案的 `.claude/settings.json` 設定 bypass，加上 `--permission-mode manual` | 會詢問，拒絕後未執行 |
| `wait-10min`：605 秒後才允許，期間未送 progress | 操作正常執行，全程 608.8 秒，exit 0 |
| `latency`：5 次 | 第一個輸出中位數 1.1 秒，總時間 2.0–2.2 秒 |
| `connectors-default`：6 次 | 只有 2 次在第一回合看得到 claude.ai connectors |
| `connectors-blocking`：6 次 | 6 次都看得到；init 由約 0.3 秒增為約 1.7 秒 |
| `ask-allow` / `ask-deny`：以 `AskUserQuestion` 提問（2026-12-24） | 會送到 permission prompt tool；允許後 agent 得到 `The user did not answer the questions.`，拒絕則得到拒絕的訊息，兩者都沒有答案 |
| `plan-allow`：`EnterPlanMode` 後 `ExitPlanMode`（2026-12-24） | 只有 `ExitPlanMode` 會詢問；允許後 agent 得知計畫已獲同意 |

另以臨時腳本確認：加上 `--mcp-config` 後，專案 `.mcp.json` 的 server 仍會載入。

終止行為（同樣以臨時腳本確認）：Claude Code 把 Bash 指令放在獨立的 process group。對它的 group 送 SIGTERM，1.1 秒後以 143 結束，沒有殘留；送 SIGKILL 則立即結束，但留下 2 個子程序。未登入時，`claude auth status` 回報 `"loggedIn": false`，`claude -p` 回覆 `Not logged in · Please run /login`，兩者都是 exit 1。

## 注意

- `--permission-mode manual` 在 init 事件中回報為 `default`
- 延遲以 Haiku 量測；較大的 model 產生回覆會更久，但啟動時間不受影響
