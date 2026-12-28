## Context

全新專案。動機與範圍見 [proposal.md](proposal.md)。影響設計的外部事實（2026-12-23 查閱）：

| 事實 | 來源 |
|---|---|
| Reply token 只能用一次，應在一分鐘內使用；LINE 明言不要依賴此時限實作 | [Messaging API reference](https://developers.line.biz/en/reference/messaging-api/#send-reply-message) |
| Loading 動畫 5–60 秒、可延續、僅限一對一 | [同上](https://developers.line.biz/en/reference/messaging-api/#display-a-loading-indicator) |
| Reply 不計入訊息數，push 會計入 | [Pricing](https://developers.line.biz/en/docs/messaging-api/pricing/) |
| Webhook URL 可用 API 設定，最多 1 分鐘生效 | [Messaging API reference](https://developers.line.biz/en/reference/messaging-api/#set-webhook-endpoint-url) |
| `claude -p` 會執行工作目錄的 hooks 與 MCP server，即使該目錄從未被信任 | [Headless](https://code.claude.com/docs/en/headless) |
| `--bare` 不載入 MCP、不使用訂閱登入，且未來會成為 `-p` 的預設 | [Headless](https://code.claude.com/docs/en/headless) |
| `--permission-prompt-tool` 可由 MCP tool 回答權限請求 | [CLI reference](https://code.claude.com/docs/en/cli-reference) |
| 第三方不得代使用者以訂閱憑證轉送請求；使用者可自行登入未修改的 Claude Code | [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) |

## Goals / Non-Goals

**Goals:**

- 一般使用者不需碰 terminal 以外的基礎設施設定，即可完成安裝到第一則回覆
- 預設設定下不消耗 LINE 訊息額度
- 任何故障都傾向不執行、不遺失結果
- 加入第二個 channel 或 agent 時，不需修改核心流程

**Non-Goals:**

- 防禦已能以同一使用者身分執行程式的攻擊者
- 高可用性或離線收訊
- 動態載入第三方 plugin；adapter 在編譯時加入

## Decisions

### 1. 架構：單一 daemon，兩個 listener

```
LINE ─HTTPS─► cloudflared ─► public listener（webhook、healthz）
                                    │ 驗簽、保存
                                    ▼
                                 SQLite ◄──────────────┐
                                    │                  │
瀏覽器 ─loopback─► console listener ─► Core ─► delivery ─► LINE API
                                  ▲ │
          權限請求（每次執行專屬） │ ▼
                          loopback │ claude -p（子程序）
                                  │ │
                          homepigeon mcp-approval（stdio MCP）
```

Public 與 console 使用不同 port 和不同 router。tunnel 只指向前者，因此設定錯誤也不會公開 console。替代方案是單一 port 以路徑區分，但只要一個路由疏漏就會外洩。

### 2. Workspace 切分

| crate | 職責 |
|---|---|
| `core` | 領域型別、`Channel` / `Agent` / `Tunnel` traits、狀態機 |
| `store` | SQLite、migrations、祕密儲存 |
| `broker` | 處理事件、排隊與執行 agent、送達結果、`/new`、`/stop`、`/status`、時限與中斷 |
| `channel-line` | 驗簽、LINE API、格式轉換 |
| `agent-claude` | CLI 偵測、執行、輸出解析、approval MCP server |
| `process` | 尋找、啟動與終止其他程式 |
| `tunnel` | cloudflared 取得與監控、自備 URL |
| `engine` | 依設定組裝並執行以上各部分，設定變更時只重啟受影響的部分 |
| `console` | 本機 web console |
| `autostart` | 登入時自動啟動，三個平台各自的機制 |
| `homepigeon` | CLI |

主要相依：`tokio`、`axum`、`reqwest`（rustls）、`rusqlite`（內建 SQLite）、`keyring`、`process-wrap`、`askama`。TLS 用 rustls，避免各平台的 OpenSSL 相依。Console 用伺服器端渲染並嵌入執行檔，不需前端建置流程。

資料庫用 `rusqlite` 而非 `sqlx`：單一使用者、單一連線不需要連線池，且其內建的 SQLite 已修補 CVE-2026-119375。所有操作都是 blocking，由 async 程式以 `spawn_blocking` 呼叫。

替代方案 Tauri 有原生視窗，但會增加各平台 WebView 相依，也不適用無桌面的 Linux。日後可包在現有 console 外層。

### 3. 每則訊息啟動一個 `claude -p`

```
claude -p --output-format stream-json --verbose
  --session-id <uuid> | --resume <id>
  --permission-mode manual
  --mcp-config <file> --permission-prompt-tool mcp__<server>__approve
```

- Prompt 走 stdin：不會出現在 process 列表，也避開 Windows `.cmd` 的引號問題
- 以絕對路徑直接啟動，不經 shell
- `--mcp-config` 為附加設定，不使用 `--strict-mcp-config`，以保留使用者的 MCP
- 設定 `MCP_CONNECTION_NONBLOCKING=0` 與 `MCP_CONNECT_TIMEOUT_MS=15000`。Connectors 預設在背景載入，實測 6 次只有 2 次在第一回合可用；設定後 6 次皆可用，啟動約增加 1.4 秒（見 [實測紀錄](../../../spikes/claude-cli/RESULTS.md)）
- 不使用 `--bare`，否則使用者的 MCP 與訂閱登入都會失效
- 終止整個 process tree 的方式依平台不同：
  - Windows 用 Job Object，broker 異常中止時也會一併結束
  - Unix 先送 SIGTERM，因為實測 Claude Code 會把每個 shell 指令放進獨立的 process group，對 group 送 SIGKILL 會留下它們；收到 SIGTERM 時它會自行清理。5 秒後仍未結束，就沿著 parent PID 找出所有子孫逐一終止
  - Unix 上 broker 被強制終止時，沒有機會停止 agent；重新啟動後該工作仍會標記為中斷
- 收到結果後最多再等 10 秒讓 CLI 結束，避免卡住的 hook 擋住後面的訊息
- 最低版本暫定為 2.1.357，即目前唯一實測過的版本；待 1.2 測試較舊版本後放寬
- 只移除從父程序繼承的 session 變數（例如 `CLAUDECODE`、`CLAUDE_CODE_SESSION_ID`、`CLAUDE_CODE_ENTRYPOINT`）；不可移除整個 `CLAUDE_CODE_*`，其中包含使用者的 provider 與登入設定
- 收到 init 事件後才保存 session ID，避免延續不存在的 session

工作的執行規則：

- `/new` 與一般訊息一起排隊，因此不會影響比它早送出的訊息
- 工作目錄變更後無法延續原本的 session（Claude Code 依目錄保存），因此開始新對話，並在回覆中說明
- 結果只在該次執行仍為 `running` 時寫入，且與狀態變更在同一個 transaction；擁有者變更時會先改變狀態，因此前任擁有者的結果不會被保存

替代方案：

- **常駐的 stream-json process**：啟動較快，但當機恢復、休眠與記憶體管理較複雜，待量測啟動延遲後再評估
- **Agent SDK**：需內嵌 Node.js 或 Python，與單一執行檔的目標衝突
- **直接呼叫 API**：失去使用者既有的登入與 MCP，偏離產品定位

### 4. 權限核准走官方的 MCP 介面

Broker 執行檔兼作 stdio MCP server（隱藏子命令 `mcp-approval`），由 `claude` 啟動。每次執行會在 loopback 開一個專屬的 listener，執行結束即關閉；MCP server 以該次執行的 token 連線，提出請求並等待決定。

原先打算共用 console listener，但專屬 listener 沒有任何核准用的訊息，連誤設權限的可能都不存在，也不受 console 是否啟用影響。

- 位址與 token 放在只有使用者本人可讀的暫存設定檔，不出現在命令列參數
- 該 token 只能建立請求與讀取該請求的決定，**不能核准**；即使 agent 讀到，也無法自行核准
- 決定只來自擁有者的 LINE postback 或已登入的 console
- 回傳單一 text block；允許時附上原始 `updatedInput`，以相容要求此欄位的版本
- 核准等待期間定期送 progress，避免 MCP idle timeout；時限由 broker 控制
- 請求狀態存在資料庫，只能從 `pending` 改變一次；工作結束、`/stop`、更換擁有者與重新啟動都會使它失效
- LINE 按鈕帶有隨機的請求 ID，且只接受與該工作同一個聊天的點擊
- 顯示的是實際輸入的每個欄位，短的欄位在前，避免過長的內容把路徑擠出畫面；看不見或會改變文字方向的字元以 `\u{…}` 顯示
- 請求優先於待領結果顯示。文字「允許」與「拒絕」不算決定，也不會傳給 agent

替代方案是 SDK 使用的 stdio control protocol，可少一個 process，但 CLI 文件未將它列為給第三方直接使用的介面。

### 5. 送達：待領結果為中心

所有輸出先寫入 `outbox`，再由取得 reply token 的事件領取。

```
收到訊息 ─► loading ─► 50 秒內完成？─是─► reply 結果
                           └否─► reply「處理中」+ 按鈕
                                      │ 點擊或任何新訊息（新的 token）
                                      ▼
                              待核准請求 > 待領結果 > 繼續等待
```

- 50 秒是可調的預設值，不是正確性的依據。Token 失效時，結果仍在 outbox
- 送出狀態為 `pending → sending → delivered`。`sending` 期間中斷則視為不確定，重送時標示可能重複
- Reply API 沒有 idempotency key，因此選擇可能重複，而不是可能遺失

- 領取方式：每個 token 是一張待用的票，最早到期的先用。有話要說就立刻用掉；沒有則保留到時限，才換成「查看結果」按鈕。同時有多張票時，只有最後一張會送出處理中訊息
- Token 只在事件標記為已處理後才交給送達流程，因此重新啟動也不會重複使用
- 按鈕帶有工作的 ID。沒有其他待領結果時，再次點擊會重送該次結果，但只限同一個聊天內的內容
- 長回覆以頁為單位領取，進度存在 outbox
- 被 LINE 明確拒絕 3 次的訊息會讓其他訊息先送，避免一則送不出去的內容卡住後面全部
- Push 只嘗試一次；失敗就留待領取。額度用盡的時間記錄在設定中，供 console 顯示

替代方案是一直持有 token 直到完成再試，失敗才 push。這會少一次點擊，但結果是否免費取決於 LINE 未保證的時效；而預設關閉 push 時，使用者也不會知道執行仍在進行。

### 6. MVP 只允許一個擁有者

讓他人透過 broker 使用等同讓對方操作這台電腦，也可能構成代他人使用訂閱的情況。單一擁有者同時簡化安全與條款問題。Schema 仍以 `channel_id + sender_id` 識別寄件者，避免日後大改。

`Gatekeeper` 是事件寫入資料庫的唯一入口，身分檢查、配對與寫入在同一個 transaction 內完成：

- 配對碼為 8 個 Crockford Base32 字元（40 bits），只存在記憶體，重新啟動即失效
- 只有格式像配對碼的訊息才計入錯誤次數，陌生人閒聊不會使配對碼失效；擁有者自己的訊息也不計入
- 配對訊息以 action 事件存入，讓它的 reply token 可送出配對完成通知；重送時會被去重，不會因寄件者已是擁有者而傳給 agent
- 更換或解除擁有者時，待處理訊息、待領結果、待核准請求與對話 session 全部清除

### 7. Quick tunnel 為預設，但不是長期方案

Quick tunnel 不需帳號，最適合首次體驗，但 URL 每次啟動都會改變，因此每次都要同步到 LINE。長期使用者由 console 引導改用 named tunnel。

- **以實際連得到為準**：`/healthz` 回傳每次啟動隨機產生的 ID，從公開網址讀到相同 ID 才算連線中。2026-12-23 實測 quick tunnel 時，cloudflared 回報已註冊，但網址的 DNS 記錄始終沒有建立（這台 Mac 與 GitHub 的 Linux、Windows runner 結果相同，原因未明），因此不能只相信它的 log。console 會在連不上時引導改用另外兩種來源
- **不提早查詢 DNS**：網址還沒生效就查詢，會讓「不存在」的結果被快取。檢查 quick tunnel 時改用同一組伺服器的既有名稱 `api.trycloudflare.com` 取得位址；最終以 LINE 自己的測試確認
- **重新啟動的條件**：只有連得到 Cloudflare、但網址沒有連回本機時才重新啟動 cloudflared。網路中斷時它會自行重連並保留網址
- **重試間隔**：網路問題最長 30 秒，以便休眠後儘快恢復；Cloudflare 端的問題最長 5 分鐘
- 使用空的設定檔並移除 `TUNNEL_*` 環境變數，避免受使用者其他 tunnel 的設定影響。Named tunnel 的 token 以環境變數傳入，不出現在命令列；其公開 hostname 需指向固定的本機 port
- Unix 上 broker 被強制終止時，cloudflared 會殘留，但只會指向已關閉的 port

cloudflared 版本與各平台 SHA-256 編譯進執行檔，隨 broker 發佈更新。下載檔與解壓後的執行檔各有一個雜湊，且每次啟動前都重新驗證執行檔。

Webhook URL 的同步記住自己最近設定的兩個 URL，其他 URL 都視為別的服務，須經同意才覆寫。同意只對當時顯示的那個 URL 有效一次。

替代方案是雲端 relay，體驗更穩定，但專案方會經手訊息並承擔營運成本，不符合產品定位。

### 8. 自動啟動使用使用者層級機制

- macOS：LaunchAgent
- Windows：登錄檔 `HKCU\...\Run`。不使用 Windows Service，因其不在使用者 session 中，無法使用登入狀態；不使用 Task Scheduler，因建立登入觸發可能需要系統管理員權限。啟動的是 `background` 指令，它以沒有視窗的方式執行 `run` 後結束，因此 agent 與 cloudflared 也不會跳出視窗。命令超過 260 字元時 Windows 會忽略，所以直接拒絕
- Linux：systemd user unit

開關在 console 的設定，CLI 的 `service` 是同一個功能。變更只影響下次登入，不會啟動或結束目前的 broker，因為操作的可能就是它。背景執行時沒有終端機可按 Ctrl-C，因此提供 `homepigeon stop`，經由 console 的金鑰要求結束。意外結束後不自動重啟。

macOS 與 Linux 的這些環境不會載入 shell profile，因此安裝時保存 `claude` 的絕對路徑與必要的 `PATH`。不保存其他環境變數，因其中可能有 API key；依賴環境變數的使用者會看到說明。

### 9. 儲存與保留

- `synchronous=FULL`：回應 LINE 200 之後，斷電也不會遺失事件
- 升級前以 `VACUUM INTO` 備份，保留最近 3 份；升級在單一 transaction 內完成，失敗即還原
- 以唯讀連線檢查格式版本，因此拒絕較新的資料時不會更動它
- 未領取的結果保留 7 天，其餘紀錄與備份保留 30 天；執行中與排隊中的工作不清理
- 刪除紀錄時覆寫已刪除的內容、清空 WAL 並刪除所有升級備份，只留事件 ID 供去重
- 祕密以每個資料目錄的隨機 ID 區隔，多份安裝不會互相覆寫

### 10. LINE 訊息的呈現

- 按鈕使用 buttons template，而非 quick reply：後者在下一則訊息出現後就會消失，長時間執行時會找不到「查看結果」
- 每頁最多 3 則文字，其餘兩則保留給「可能重複」的說明與按鈕
- LINE 以 UTF-16 code unit 計算長度，切分以 grapheme 為單位，優先切在換行與空白
- 無法建立連線時自動重試，因為 LINE 確定沒收到。Reply 送出後結果不明時不重試；push 帶有 `X-Line-Retry-Key`，可安全重試一次
- 事件在 LINE 端已是 standby 模式時忽略，由其他服務回應

### 11. Console 的存取

- `homepigeon open` 以資料目錄中的金鑰（`console.json`，權限 0600，每次啟動更換）向 console 取得一次性連結，60 秒內有效。Log 不記錄連結
- 所有路徑都在每次啟動隨機產生的 prefix 之下，cookie 也只限該路徑。同一台電腦上不同 port 的服務會共用 cookie，若不如此，agent 啟動的開發伺服器也會收到 session
- `Host` 必須完全等於監聽的位址；變更操作的 `Origin` 必須存在且相符。因此 `Referrer-Policy` 用 `same-origin`，因為 `no-referrer` 會讓表單送出 `Origin: null`
- 閒置 12 小時後登出，頁面的自動更新不算使用
- 畫面自動更新後，按鈕會停用 0.8 秒，避免點擊時內容剛好換成另一個權限請求
- Webhook 預設使用固定的 port 47381，因為 named tunnel 與自備 URL 需要指向它
- 改用另一個官方帳號時解除配對，因為 LINE 的 user ID 依 provider 而異

### 12. 建置

四個 target 都在 GitHub Actions 的原生 runner 建置與測試。0.3.0 以前另有 Intel Mac（`x86_64-apple-darwin`）；主流的 Mac 已是 Apple Silicon，之後不再提供安裝檔，仍可自行編譯。Linux 使用 musl 靜態連結。不以交叉編譯作為 release 來源，因為 process tree、金鑰儲存與自動啟動都需要在真實平台測試。

Release 先建立為草稿，由人檢查後發佈。每個壓縮檔在上傳前都會解開並實際啟動一次；Linux 的檔案另在 Alpine 容器執行，確認沒有相依。Windows 靜態連結 C runtime。壓縮檔附上第三方元件的授權，由 `cargo about` 產生。

## Risks / Trade-offs

- **[Prompt injection：agent 讀到的網頁或郵件誘導它執行操作]** → 權限預設詢問、不提供全部略過、核准畫面顯示實際輸入。使用者既有的 allow 規則與 `PermissionRequest` hook 仍可能直接放行，console 需明確說明
- **[LINE 帳號被盜等於電腦被操作]** → 權限核准只能降低影響，因為核准也在同一個 LINE 帳號。Console 可立即解除配對；後續評估高風險操作需本機確認
- **[Agent 以同一使用者身分執行，經核准的 shell 指令可存取 broker 資料]** → 列為非目標並寫入安全文件；祕密存放於 OS 金鑰儲存區以減少意外外洩
- **[`-p` 未來預設為 `--bare`]** → 啟動時偵測 MCP 與登入是否可用，CI 每日以最新 CLI 執行相容性測試；目前文件未見反向旗標，屬待追蹤風險
- **[Anthropic 調整訂閱用於 `-p` 的規則]** → Broker 不處理計費，CLI 支援的登入方式都可使用；公開發行前取得確認
- **[處理超過 50 秒需要多點一次]** → 接受此取捨以保證免費；可開啟 push
- **[Quick tunnel 不穩定或被限制]** → 自動重啟、狀態顯示、引導使用 named tunnel
- **[未簽章的執行檔在 Windows 與 macOS 會被警告]** → 限 beta 使用；正式版前以獨立 change 處理簽章與公證
- **[macOS 未簽章的執行檔更新後，Keychain 可能再次詢問授權，背景執行時會卡住]** → 待 11.1 實測；簽章後的正式版可避免
- **[LINE 內容經過 Cloudflare 與 LINE]** → 在設定流程與隱私說明中揭露

## Migration Plan

全新專案，無資料遷移。發佈順序為：內部 dogfood、公開 beta（標示未簽章）、簽章後的正式版。Beta 期間 rollback 以重新安裝前一版並還原遷移前備份進行。

## 已決定事項

- **名稱**：`homepigeon`。2026-12-23 查詢 crates.io、npm、Homebrew 與 GitHub 帳號皆無同名項目，網路搜尋未見同名產品。2026-12-28 完成台灣與美國的商標檢索，沒有相同名稱
- **授權**：開源，MIT OR Apache-2.0
- **條款**：公開文件支持目前設計，依據與限制見 [docs/compliance.md](../../../docs/compliance.md)

## Open Questions

1. Anthropic 對 `docs/compliance.md` 中待確認問題的書面答覆（2026-12-28 決定：公開 beta 前不必取得）
2. 最低 Claude Code 版本，由 task 1.2 的實測決定
