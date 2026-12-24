## Context

Broker 是命令列程式，主控台是本機網頁。桌面使用者需要看得見的程式，但沒有桌面的 Linux 主機仍要能執行同一個 broker。

## Decisions

### 1. 桌面程式與 broker 是兩個 process

`homepigeon-app` 只管圖示，broker 仍是 `homepigeon run`。它們經由 `console.json` 的金鑰與主控台的 loopback listener 溝通，與 `homepigeon open`、`stop` 相同。

- Windows 的圖形程式沒有 console，它啟動的每個命令列程式都會跳出視窗。broker 以 `CREATE_NO_WINDOW` 啟動後，agent 與 cloudflared 共用那個隱藏的 console
- Broker 異常結束時，圖示還在，能說明並重新啟動
- macOS 的圖示必須在 main thread，不影響 broker 的 async runtime

替代方案是單一 process，程式較少，但在 Windows 會有上述的視窗問題。

### 2. 看管規則

- 已有 broker 在執行（例如從 CLI 啟動）時，直接接上，不另外啟動
- Broker 正常結束代表有人要求結束，桌面程式也跟著結束。`homepigeon stop` 因此能結束全部，供安裝程式使用
- 異常結束時不自動重啟，以免反覆失敗；圖示顯示已停止，由使用者重新啟動
- 桌面程式被強制結束時 broker 繼續執行，下次開啟時接上

### 3. 再次開啟等於開啟主控台

同一資料目錄只有一個桌面程式，以檔案鎖判斷。再次開啟時開啟主控台後結束；macOS 會通知原本的程式，由它開啟。

### 4. PATH 取自登入 shell

從 Finder 或登入項目啟動的程式只有系統預設的 `PATH`，agent 會找不到 `node`、`git` 等工具。桌面程式在 macOS 啟動 broker 前，執行一次使用者的登入 shell 取得 `PATH`，10 秒內沒有結果就用原本的。只取 `PATH`，因為其他變數可能有 API key。

### 5. 環境檢查是設定的第一步

| 項目 | 未通過時 |
|---|---|
| 程式位置（macOS） | 必須先處理：從 `.dmg` 直接執行時，退出映像檔後自動啟動與權限詢問都會失效 |
| Claude Code 已安裝、版本足夠、已登入 | 必須先處理 |
| 系統的金鑰儲存區 | 提醒 |
| 接收 LINE 訊息的連接埠 | 提醒，可在公開網址的步驟更換 |
| 能連線到 LINE | 提醒 |
| cloudflared | 說明，下載需要在後面的步驟同意 |

看過結果並按「繼續」才算完成。已經選過工作目錄的既有使用者視為完成，不會被退回。連線檢查不帶任何憑證或識別資料。

### 6. 安裝檔

- macOS：`.app` 放在 `.dmg`，拖到「應用程式」。`LSUIElement` 讓它不出現在 Dock。以 ad-hoc 簽署，讓 bundle 完整
- Windows：Inno Setup，安裝到 `%LOCALAPPDATA%\Programs\homepigeon`，不需要系統管理員權限。CI 的 image 已內建
- 升級時先結束執行中的 broker，否則 Windows 無法取代檔案

### 7. 圖示

自行繪製的鴿子，不使用 Claude、Anthropic 或 LINE 的標誌。macOS 使用 template image，隨選單列深淺變色；需要使用者處理時加上圓點，且選單有文字說明，不只靠圖示。

## Risks

- **沒有簽章**：macOS 會擋下第一次開啟，Windows SmartScreen 會警告 → 文件與發佈說明寫明步驟；macOS 每次更新後會再次詢問鑰匙圈
- **登入 shell 的設定檔有副作用或很慢** → 只執行一次、有時限、輸入與輸出不接到終端機
- **選單列圖示過多時 macOS 會隱藏圖示** → 再次開啟程式就會開啟主控台
