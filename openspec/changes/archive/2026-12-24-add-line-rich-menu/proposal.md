## Why

`/new`、`/stop`、`/status` 要記得又要打字，在手機上不方便。LINE 的 rich menu 可以在聊天室下方放按鈕，按一下就送出指令。

## What Changes

- 新增一個 rich menu，有「新對話」「停止」「狀態」三個按鈕，效果和打 `/new`、`/stop`、`/status` 相同；打字的指令不變
- 主控台新增「聊天室選單」頁面，可以啟用、更新與移除選單
- 官方帳號已有其他選單時先說明，擁有者同意後才改用，且不刪除別人的選單
- 選單圖片與產生圖片的程式都放進 repo

## Capabilities

### New Capabilities
- `line-rich-menu`: 選單的內容、建立、更新、移除，以及與其他選單共存

### Modified Capabilities

（`add-line-claude-mvp` 尚未封存，沒有既有的 spec 可修改；其中的需求仍然成立）

## 不在範圍內

- 為個別使用者設定不同的選單
- 讓使用者自訂按鈕、文字或圖片
- 依狀態切換選單，例如只在執行中顯示「停止」
- 啟動或升級時自動建立或更新選單
- 其他訊息通道的選單

## Impact

- `channel-line` 新增 rich menu 的 API；圖片上傳使用 `api-data.line.me`
- `engine`、`console` 各新增一個檔案，既有頁面只加上連結
- Broker、資料格式與相依套件不變
