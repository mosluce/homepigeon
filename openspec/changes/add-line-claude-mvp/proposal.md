## Why

Agent CLI（Claude Code、Codex 等）能操作使用者的電腦與 MCP，但離開電腦後，只能透過各家自己的介面使用。台灣使用者的日常通道是 LINE，而現有的 bridge 對 LINE 支援較淺：需自備公開 URL，或回覆一律使用會消耗額度的 push message。

本 change 建立第一個可公開發行的版本：安裝一個執行檔、填入 LINE OA 資訊、完成配對，就能從 LINE 使用自己電腦上的 Claude Code。

## What Changes

- 新增 Rust 單一執行檔 `homepigeon`，支援 Windows、Linux、macOS
- 接收 LINE 一對一文字訊息，交給使用者已登入的 `claude` CLI，並回傳結果
- 以 reply message 為優先的送達策略；預設完全不使用 push message
- 以本機產生的配對碼綁定唯一的擁有者，其他人的訊息一律不處理
- Agent 需要權限時，在 LINE 以按鈕允許或拒絕
- 自動管理 cloudflared tunnel，並更新 LINE webhook URL；也接受使用者自備的 URL
- 提供只在本機開放的 web console，用於設定、配對與檢視狀態

**不在範圍內**

- Discord 與其他通道；Codex、Grok、Muse 與其他 agent（保留 adapter 介面，不實作）
- LINE 群組、多人共用、圖片與檔案、排程
- 雲端 relay、託管服務、帳號系統
- 電腦休眠或關機時的訊息處理
- 程式碼簽章與自動更新（公開正式版前以另一個 change 處理）

## Capabilities

### New Capabilities

- `line-channel`: LINE OA 設定、webhook 驗簽、事件保存與去重、支援的訊息類型
- `reply-delivery`: reply 優先的送達、處理中提示、待領結果、長文切分、push 的使用條件
- `owner-pairing`: 以配對碼綁定擁有者，拒絕其他寄件者
- `agent-runner`: agent CLI 偵測、執行、對話延續、佇列、取消與錯誤處理
- `tool-approval`: agent 權限請求的轉送、核准、拒絕與逾時
- `public-tunnel`: tunnel 的取得、啟動、監控，以及 LINE webhook URL 同步
- `local-console`: 本機 web console 的存取控制、設定流程、狀態與祕密保存
- `app-distribution`: 三平台的建置、安裝、登入後自動啟動與資料位置

### Modified Capabilities

（無，全新專案）

## Impact

- **程式碼**：新的 Cargo workspace；不影響既有 repo
- **外部 API**：LINE Messaging API（reply、push、loading、webhook endpoint）、GitHub Releases（下載 cloudflared）
- **外部程式**：`claude` CLI（使用者自行安裝與登入）、`cloudflared`
- **法遵**：公開發行前，須向 Anthropic 確認「使用者以自己的訂閱登入未修改的 Claude Code，由第三方本機程式啟動」符合條款
