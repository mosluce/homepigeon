## 1. 先驗證關鍵假設

- [ ] 1.1 寄出 `docs/compliance.md` 的詢問信，並將 Anthropic 的書面答覆記錄於該文件（2026-12-28 決定：不再是 MVP 與公開 beta 的前置條件，移至 `docs/todo.md`）
- [ ] 1.2 在三個平台以真實 `claude` 驗證：stdin prompt、`--session-id` 與 `--resume`、保留使用者 MCP、`--permission-prompt-tool` 等待 10 分鐘後仍可允許；記錄最低版本（macOS 已通過，見 `spikes/claude-cli/RESULTS.md`；Windows：2026-12-30 在 Windows 11 Arm64 VM（以模擬方式執行 x64 版，UAC 開啟，Claude Code 2.1.358）通過對話、延續對話，以及等待約 9 分鐘後允許；Linux：2026-12-28 通過對話、延續對話與允許，沒有另外測等待時間；尚缺使用者自己的 MCP 與最低版本）
- [x] 1.3 驗證使用者設定為 `bypassPermissions` 時，`--permission-mode manual` 會覆寫它，且未預先允許的操作會觸發請求
- [x] 1.4 以測試 OA 驗證：50 秒時 reply、postback 取得新 token、loading 延續；記錄 token 實際時效（2026-12-24 以真實帳號：約 50 秒時的 reply 被接受；點「查看結果」後 loading 再次出現，32 秒後以新 token 送達結果。Token 約 50 秒內可用，沒有量測上限，因為設計不依賴它。LINE 電腦版沒有顯示 loading）
- [x] 1.5 量測 `claude -p` 冷啟動到第一個輸出的時間；若中位數超過 10 秒，重新評估 design 決策 3

## 2. 專案骨架

- [x] 2.1 建立 Cargo workspace 與七個 crate，設定 `unsafe_code = "forbid"`、rustfmt、clippy
- [x] 2.2 建立 CI：Windows、Linux、macOS 執行 fmt、clippy、test 與相依套件稽核
- [x] 2.3 在 `core` 定義 `Channel`、`Agent`、`Tunnel` traits 與領域型別，並提供測試用 fake
- [x] 2.4 實作 CLI 命令（`run`、`open`、`service`）、各平台資料目錄、檔案權限與單一執行個體鎖（`open` 與 `service` 目前只有命令入口，功能分別在 10.1 與 11.1）
- [x] 2.5 設定 log，並以測試確認祕密、訊息與回覆不會出現

## 3. 儲存

- [x] 3.1 建立 schema：events、runs、sessions、outbox、approvals、owner、settings
- [x] 3.2 實作 migration、遷移前備份與拒絕較新格式，並測試升級與降級
- [x] 3.3 以 OS 金鑰儲存區實作祕密儲存，加上 Linux 需同意的 0600 檔案備援；三平台測試
- [x] 3.4 實作保留期限清理與刪除紀錄

## 4. LINE channel

- [x] 4.1 實作 public listener：body 上限、constant-time 驗簽、空事件、404 預設
- [x] 4.2 實作先保存再回應、`webhookEventId` 去重與重新啟動後的處理，並測試在各階段中止
- [x] 4.3 實作 LINE API client：reply、push、loading、bot info、webhook endpoint 的讀取、設定與測試
- [x] 4.4 實作事件篩選：一對一、文字、postback、不支援的類型、群組
- [x] 4.5 實作 Markdown 轉純文字與切分，測試 CJK、emoji、程式碼與 URL

## 5. 配對

- [x] 5.1 實作配對碼的產生、過期、單次使用與錯誤次數限制
- [x] 5.2 實作寄件者檢查，並測試陌生人的內容不會保存或傳給 agent
- [x] 5.3 實作更換擁有者與解除配對，包含取消工作與隔離舊資料（執行中的 process 由 6.7 監看擁有者變更後終止）

## 6. Agent 執行

- [x] 6.1 實作 `claude` 偵測、版本檢查、手動路徑與登入狀態錯誤（含 Windows 的 `.exe` 與 `.cmd`）
- [x] 6.2 實作子程序執行與 stream-json 解析，以 fake CLI 測試分段輸出、未知事件與異常結束
- [x] 6.3 實作連接器就緒等待與未連線、需授權狀態的紀錄
- [x] 6.4 測試特殊字元的 prompt 在三平台都原樣送達
- [x] 6.5 實作 process tree 終止，三平台測試孫程序也會結束
- [x] 6.6 實作 session 延續、`/new` 與 session 遺失處理
- [x] 6.7 實作依序佇列、`/stop`、`/status`、執行時限與中斷標記；監看 `Gatekeeper::owner`，擁有者變更時立即終止執行，且不保存其結果

## 7. 送達

- [x] 7.1 實作 outbox 狀態機與領取順序，並以屬性測試確認結果不遺失、token 不重複使用
- [x] 7.2 實作 loading、50 秒處理中訊息、「查看結果」與「繼續」按鈕
- [x] 7.3 實作不確定送達的處理與可能重複標示
- [x] 7.4 實作 push 設定與額度用盡處理，並測試預設設定下從未呼叫 push

## 8. 權限核准

- [x] 8.1 實作 `mcp-approval` stdio server，以及只能建立請求的單次執行 token
- [x] 8.2 實作請求狀態機：單次決定、逾時、工作結束與 broker 中止時拒絕
- [x] 8.3 實作 LINE 請求訊息、按鈕、截短標示與 console 決定
- [x] 8.4 安全測試：agent 持有的 token 無法核准、偽造與重播的 postback 無效

## 9. Tunnel

- [x] 9.1 實作 cloudflared 偵測、經同意的下載、SHA-256 驗證與 macOS 解壓縮
- [x] 9.2 實作 quick tunnel、named tunnel 與自備 URL
- [x] 9.3 實作 webhook URL 同步、覆寫確認與「Use webhook」檢查
- [x] 9.4 實作健康檢查、漸增間隔重啟與結束清理，三平台以模擬的斷線與失效測試恢復（真實休眠在 11.4 驗證）
- [x] 9.5 以真實的 quick tunnel 與 named tunnel 各完成一次連線（quick tunnel 用手動觸發的 Live workflow，2026-12-28 在三個平台通過；named tunnel 同日在 macOS 以真實網域通過）

## 10. Console

- [x] 10.1 實作 loopback listener、一次性連結、session、`Host` 與 `Origin` 檢查，並測試 CSRF 與 DNS rebinding
- [x] 10.2 實作可中途繼續的引導設定，包含工作目錄風險說明
- [x] 10.3 實作狀態、工作、權限請求、紀錄與設定頁面
- [x] 10.4 確認所有祕密在頁面與 API 都只顯示遮罩
- [x] 10.5 實作資料夾瀏覽與新建，選擇工作目錄時不需要輸入路徑

## 11. 發佈

- [x] 11.1 實作三平台的自動啟動與 console 開關，並在 CI 以各系統的登入機制測試（真實重新登入後使用 `claude` 在 11.4 驗證）
- [x] 11.2 建立 tag 觸發的 release workflow：五個 target、SHA-256、任一失敗即不發佈
- [x] 11.3 撰寫安裝、LINE OA 設定、安全模型與隱私說明
- [ ] 11.4 在三平台的乾淨環境完成端對端驗證：安裝、設定、重新登入後自動啟動、對話、長任務、核准、停止、休眠恢復、移除（macOS VM 上，0.3.0 與 Codex：安裝、設定、對話、強制關機後恢復皆通過；凍結程序 90 秒後 18 秒內以新網址恢復。VM 不支援睡眠，真實的睡眠與喚醒尚未通過，2026-12-28 決定不再是 MVP 的前置條件，移至 `docs/todo.md`。Linux：2026-12-28 在乾淨的 Ubuntu 24.04 arm64 VM 通過安裝、設定、重新開機後自動啟動、對話、長任務、核准、停止、移除。Windows：2026-12-30 在 Windows 11 Arm64 VM（以模擬方式執行 x64 版，UAC 開啟，Claude Code 2.1.358）通過安裝、設定、重新開機後自動啟動、對話、長任務、核准、停止、移除。只剩真實的睡眠與喚醒）
- [x] 11.5 完成 `homepigeon` 的正式商標檢索後，才發佈公開 beta（2026-12-28 完成台灣智慧局與美國 USPTO 的檢索，沒有相同名稱；同日決定不再等待 task 1.1）
