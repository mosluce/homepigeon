## Context

以真正的 Codex 0.180.0 接上本機的假模型伺服器實測（2026-12-24），沒有登入，也沒有使用任何帳號。

## Decisions

### 使用 `codex app-server`，不用 `codex exec`

`app-server` 是官方文件列出、用於嵌入其他產品的介面，能把權限請求交給 client 決定；`exec` 不能。每次執行啟動一個 process，以 stdio 溝通，結束時關閉 stdin。實測關閉後 0.1 秒內結束，背景指令也一併終止。

### `sandbox: read-only` 搭配 `approvalPolicy: on-request`

| 組合 | 實測 |
|---|---|
| `untrusted` | 連 `cat` 都要核准，在 LINE 上無法使用 |
| `workspace-write` + `on-request` | 工作目錄內的修改不會詢問，而且會把專案寫入使用者設定、標為信任，之後專案設定會自動生效 |
| `read-only` + `on-request` | 讀取直接執行；修改檔案、連網或離開沙箱要核准；不會自動信任專案 |

每次都明確指定，並指定 `approvalsReviewer: user`，因此會蓋過使用者設定中的 `never`、`danger-full-access` 或自動審核。

與 Claude Code 的差異：Codex 可以不經詢問讀取工作目錄以外的檔案。需要在選擇工作目錄時說明。

### 權限請求的對應

- 指令：顯示完整指令、目錄與理由。
- 修改檔案：請求本身只有編號，內容取自先前的 `item/started`。找不到內容就拒絕，因為不能請擁有者同意看不到的東西。
- MCP 工具：以 `mcpServer/elicitation/request` 送來，`codex_approval_kind` 為 `mcp_tool_call`。其他表單一律拒絕。
- 只回覆單次同意，不使用「整個 session」或「永遠」。

### 登入由 agent 自己進行

按下按鈕才執行 `claude auth login` 或 `codex login`，由它開啟瀏覽器。homepigeon 不讀取它的輸出，不顯示登入網址，只等它結束後重新檢查。不使用 app-server 的登入 API，避免登入流程看起來屬於 homepigeon。

### 對話不跨 agent

Codex 的 session 保存時加上 `codex:` 前綴，沒有前綴的屬於 Claude Code，因此不需要改資料庫。更換 agent 後，下一則訊息開始新的對話並說明原因。

### 檢查的順序

安裝位置 → agent 安裝 → agent 登入 → 金鑰儲存區 → LINE 連線 → 連接埠。前三項必須通過，後三項可以略過。金鑰儲存區放在登入之後，系統的詢問視窗才會在畫面說明它的時候出現。`cloudflared` 不再列入，因為設定公開網址時本來就會處理。

等待安裝或登入時，頁面開著就每隔幾秒自動重新檢查，不必按按鈕。

## Risks

- app-server 的 CLI 說明標示為 experimental，但協定文件把這裡使用的方法列為穩定介面。版本低於測試過的 0.180.0 時要求更新。
- Windows 的 Codex 沙箱尚未以真正的電腦測試。
