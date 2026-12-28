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
Console SHALL 依序引導完成 agent 偵測、工作目錄、LINE 憑證、公開 URL 與第一個官方帳號的配對。每一步 MUST 即時驗證，中途離開後 MUST 可從未完成的步驟繼續。至少一個官方帳號完成設定後，尚未完成的其他帳號 MUST NOT 使 console 回到引導設定。

#### Scenario: 首次設定
- **WHEN** 使用者完成所有步驟
- **THEN** console 顯示可以從 LINE 傳送訊息

#### Scenario: 中途離開
- **WHEN** 使用者完成 LINE 憑證後關閉瀏覽器，稍後再開啟
- **THEN** console 從下一個未完成的步驟繼續

#### Scenario: 第二個帳號尚未完成
- **WHEN** 第一個官方帳號已可使用，第二個還沒有配對
- **THEN** 開啟 console 時顯示狀態頁，並標示第二個帳號需要處理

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
Console SHALL 顯示 agent、每個官方帳號、tunnel 與配對的狀態、執行中的工作、待核准的請求，以及最近的執行紀錄。工作、請求與紀錄 MUST 標明所屬的官方帳號。擁有者 MUST 可停止工作、決定權限請求，以及刪除紀錄。

#### Scenario: 兩個工作同時執行
- **WHEN** 兩個官方帳號都有工作執行中，擁有者在 console 停止其中一個
- **THEN** console 列出兩個工作與各自的官方帳號，且只有選擇的工作停止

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

### Requirement: 顯示與關閉自動允許
Console SHALL 在狀態頁分別顯示每個官方帳號目前的自動允許、範圍與剩餘時間，並顯示每個開啟 yolo 模式的 agent，讓擁有者關閉。除了 yolo 模式，console MUST NOT 提供開啟自動允許的方式；在 console 決定權限請求時只能允許一次或拒絕。

#### Scenario: 從 console 關閉
- **WHEN** 工作執行期間擁有者在 console 關閉自動允許
- **THEN** 工作繼續執行，下一個請求恢復詢問

#### Scenario: 在狀態頁關閉 yolo 模式
- **WHEN** yolo 模式開啟，擁有者在狀態頁按下「恢復詢問」
- **THEN** yolo 模式關閉，該 agent 頁面的核取方塊也變為未勾選

#### Scenario: 在 console 決定請求
- **WHEN** 狀態頁有等待中的權限請求
- **THEN** 頁面只提供「允許這一次」與「拒絕」

#### Scenario: 顯示時剛好到期
- **WHEN** 擁有者點擊關閉時，自動允許已經失效
- **THEN** 頁面說明目前沒有自動允許，不顯示為錯誤

