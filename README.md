# homepigeon

在自己的電腦上，用自己已登入的 AI agent CLI，從 LINE 等訊息通道與它對話。

> 狀態：開發初期。已在 macOS、Linux（Ubuntu 24.04 arm64）與 Windows 11（Arm64 虛擬機）上以真實的 LINE 官方帳號完成對話與權限核准，尚未在 x64 的電腦測試。目前的版本都是測試版本，見 [Releases](https://github.com/mosluce/homepigeon/releases) 與[變更紀錄](CHANGELOG.md)。規格見 [`openspec/specs/`](openspec/specs/)。

- 技術棧：Rust，單一執行檔，支援 Windows、Linux、macOS
- MVP：一或多個 LINE 官方帳號的一對一聊天 + 一或多個使用 Claude Code 或 Codex 的 agent + cloudflared tunnel
- 規格流程：OpenSpec（`openspec list`、`openspec validate --all --strict`）

## 文件

- [安裝、自動啟動、升級與移除](docs/install.md)
- [設定 LINE 官方帳號與公開網址](docs/line.md)
- [安全與隱私](docs/security.md)
- [回報安全問題](SECURITY.md)
- [待辦事項](docs/todo.md)
- [前期研究：更多 agent、沙箱、多人共用、多個 OA](docs/research/2026-12-agents-groups-accounts.md)

## 開發

需要 Rust 1.100 以上。

```sh
cargo run -- run                  # 啟動 broker，Ctrl-C 結束
cargo run -- open                 # 在另一個終端機開啟主控台
cargo build && cargo run --bin homepigeon-app   # 改用選單列圖示（macOS、Windows）
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo deny check
```

Linux 上的測試需要 `bubblewrap`；Ubuntu 另需啟用 AppArmor 設定，見 `.github/workflows/ci.yml`。

| crate | 職責 |
|---|---|
| `core` | 領域型別，`Channel` / `Agent` / `Tunnel` traits，測試用 fake |
| `store` | SQLite、升級與備份、保留期限、祕密儲存 |
| `broker` | 每個官方帳號一個：排隊與執行 agent，把結果送達擁有者，處理 `/new`、`/stop`、`/status`、權限請求與自動允許、時限與中斷 |
| `channel-line` | LINE webhook、Messaging API、rich menu、Markdown 轉純文字與切分 |
| `agent-claude` | 尋找並執行 Claude Code、解析輸出、終止 process tree |
| `agent-codex` | 尋找並執行 Codex，以 `codex app-server` 溝通並轉交權限請求 |
| `process` | 尋找、啟動與終止其他程式 |
| `sandbox` | 限制程式看得到的檔案，並測試這台電腦能否做到 |
| `tunnel` | cloudflared 的下載、執行與監控，以及自備 URL |
| `engine` | 依設定組裝並執行 channel、broker、agent 與 tunnel，提供 console 使用的操作 |
| `console` | 本機 web console：登入、引導設定、狀態、權限請求、紀錄與設定 |
| `autostart` | 登入時自動啟動，三個平台各自的機制 |
| `homepigeon` | CLI、資料目錄、log、`open`、`stop` |

### 發佈

1. 更新 `Cargo.toml` 的 `version` 與 `Cargo.lock`，在 `CHANGELOG.md` 最上面加上這個版本的段落，並提交。沒有這個段落時 workflow 會失敗。
2. 推送對應的 tag，例如 `v0.1.0`。`Release` workflow 會測試並建置四個 target，任一失敗就不會產生 release。
3. 檢查產生的**草稿** release（說明中已包含該版本的變更），再手動發佈。

手動執行 `Release` workflow 可以在不建立 release 的情況下試建。

## 授權

以 MIT 或 Apache-2.0 雙授權釋出，使用者可任選其一。見 [LICENSE-MIT](LICENSE-MIT) 與 [LICENSE-APACHE](LICENSE-APACHE)。

本專案是獨立的開源專案，與 Anthropic、OpenAI 及 LINE 沒有隸屬或背書關係。使用 agent 訂閱的相關條款見 [docs/compliance.md](docs/compliance.md)。
