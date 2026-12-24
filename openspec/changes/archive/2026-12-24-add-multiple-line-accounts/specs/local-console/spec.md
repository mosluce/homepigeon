## MODIFIED Requirements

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
