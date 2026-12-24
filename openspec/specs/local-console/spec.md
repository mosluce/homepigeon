# local-console Specification

## Purpose
提供只能從本機存取的網頁主控台，讓擁有者完成設定、查看狀態與執行紀錄、決定權限請求，同時避免其他網站或程式存取，也不顯示祕密。

## Requirements
### Requirement: 僅限本機存取
Console SHALL 只監聽 loopback 位址，並使用與 webhook 不同的 listener。所有頁面與 API MUST 需要登入 session；session MUST 由本機指令產生的一次性連結建立。系統 MUST 檢查 `Host`，並對所有變更操作檢查 `Origin`。

#### Scenario: 開啟 console
- **WHEN** 使用者執行 `homepigeon open`
- **THEN** 瀏覽器以一次性連結開啟並登入 console

#### Scenario: 沒有 session
- **WHEN** 本機的其他程式在沒有 session 的情況下呼叫 console API
- **THEN** 系統回應 401，不洩漏設定

#### Scenario: 惡意網站
- **WHEN** 使用者瀏覽的外部網站向 console 送出請求，或利用 DNS rebinding 存取
- **THEN** 系統拒絕該請求

### Requirement: 引導設定
Console SHALL 依序引導完成 agent 偵測、工作目錄、LINE 憑證、公開 URL 與配對。每一步 MUST 即時驗證，中途離開後 MUST 可從未完成的步驟繼續。

#### Scenario: 首次設定
- **WHEN** 使用者完成所有步驟
- **THEN** console 顯示可以從 LINE 傳送訊息

#### Scenario: 中途離開
- **WHEN** 使用者完成 LINE 憑證後關閉瀏覽器，稍後再開啟
- **THEN** console 從下一個未完成的步驟繼續

### Requirement: 瀏覽並選擇資料夾
Console SHALL 讓擁有者瀏覽執行 broker 的電腦上的資料夾，並從中選擇或新建工作目錄，不需要輸入路徑。選擇後 MUST 仍先顯示風險說明並取得確認。

#### Scenario: 選擇資料夾
- **WHEN** 擁有者瀏覽到想要的資料夾並選擇它
- **THEN** 頁面顯示這個資料夾的風險說明，確認後才設為工作目錄

#### Scenario: 建立新的資料夾
- **WHEN** 擁有者在瀏覽中的資料夾輸入新名稱
- **THEN** 系統只在該資料夾內建立一層新資料夾，不接受含有路徑的名稱

#### Scenario: 無法讀取
- **WHEN** 作業系統不允許讀取某個資料夾
- **THEN** 頁面說明原因，並仍可回到上一層

### Requirement: 狀態與紀錄
Console SHALL 顯示 agent、LINE、tunnel 與配對的狀態、執行中的工作、待核准的請求，以及最近的執行紀錄。擁有者 MUST 可停止工作、決定權限請求，以及刪除紀錄。

#### Scenario: tunnel 離線
- **WHEN** tunnel 無法連線
- **THEN** console 顯示離線的元件、原因與建議的處理方式

#### Scenario: 刪除紀錄
- **WHEN** 擁有者刪除執行紀錄
- **THEN** broker 保存的訊息與結果被刪除，console 說明 agent CLI 自己保存的 session 不受影響

### Requirement: 保護祕密
系統 SHALL 將 LINE 憑證與 tunnel token 存放在作業系統的金鑰儲存區。祕密 MUST NOT 出現在 log、錯誤訊息、命令列參數或傳給 agent 的環境變數中，console 儲存後 MUST 只顯示遮罩。

#### Scenario: 檢視已儲存的憑證
- **WHEN** 擁有者開啟 LINE 設定頁
- **THEN** 頁面只顯示遮罩後的值，API 回應也不含完整憑證

#### Scenario: Linux 沒有可用的金鑰服務
- **WHEN** 系統上沒有 Secret Service
- **THEN** 系統說明風險，並在擁有者同意後才改存於權限為 0600 的檔案

#### Scenario: log 內容
- **WHEN** 系統以預設等級記錄一次完整的執行
- **THEN** log 不含祕密、訊息內容與 agent 回覆

