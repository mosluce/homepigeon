# line-channel Specification

## Purpose
連接擁有者的 LINE 官方帳號，只接受簽章正確的 webhook，先保存事件再回應 LINE，並去除重複的事件，讓訊息不會遺失，也不會重複執行。
## Requirements
### Requirement: 設定 LINE OA
系統 SHALL 讓擁有者為每個 LINE OA 填入 channel secret 與 channel access token，並在儲存前向 LINE 驗證 access token。驗證失敗時 MUST NOT 儲存。更新既有 OA 的憑證時，MUST 確認仍是同一個 OA。

#### Scenario: 憑證有效
- **WHEN** 擁有者填入有效的 channel access token 與 channel secret
- **THEN** 系統儲存憑證，並顯示該 OA 的名稱

#### Scenario: access token 無效
- **WHEN** LINE 拒絕該 access token
- **THEN** 系統不儲存憑證，並指出是 access token 無效

#### Scenario: 更新時填入另一個 OA 的憑證
- **WHEN** 擁有者在既有 OA 的設定填入另一個 OA 的憑證
- **THEN** 系統不儲存，保留原本的憑證與配對，同時指出目前連結的與填入的各是哪一個 OA，並引導以新增的方式連結

#### Scenario: 找不到已連結 OA 的憑證
- **WHEN** 已連結的 OA 在金鑰儲存區中沒有憑證
- **THEN** 系統指出是哪一個 OA，請擁有者重新輸入或移除它，不得顯示憑證已儲存；重新輸入後保留原本的配對

### Requirement: webhook 簽章驗證
系統 SHALL 以 webhook 路徑所屬 OA 的 channel secret，對未經改動的 request body 驗證 `x-line-signature`，且比較 MUST 為 constant-time。驗證失敗的請求 MUST 被拒絕，且不得產生任何其他作用。

#### Scenario: 簽章正確
- **WHEN** 收到簽章正確的 webhook
- **THEN** 系統保存事件並回應 200

#### Scenario: 簽章錯誤或缺少
- **WHEN** 收到簽章錯誤或沒有簽章的請求
- **THEN** 系統回應 4xx，不保存也不處理其內容

#### Scenario: 以另一個 OA 的 secret 簽章
- **WHEN** 請求以 OA「工作助手」的 secret 簽章，卻送到「程式助手」的路徑
- **THEN** 系統回應 4xx，不保存也不處理其內容

#### Scenario: 未知的路徑
- **WHEN** 請求送到不存在或已移除的 OA 路徑
- **THEN** 系統回應 404，且不透露有哪些 OA

#### Scenario: LINE 的驗證請求
- **WHEN** 收到簽章正確但 `events` 為空的請求
- **THEN** 系統回應 200

#### Scenario: body 過大
- **WHEN** request body 超過 1 MiB
- **THEN** 系統在讀完 body 前拒絕請求

### Requirement: 先保存再回應
系統 SHALL 在回應 200 之前將事件寫入持久儲存，並 MUST 在回應後非同步處理。寫入失敗時 MUST 回應 5xx。

#### Scenario: agent 執行很久
- **WHEN** 一則訊息觸發需時數分鐘的執行
- **THEN** webhook 請求不等待執行結果即回應 200

#### Scenario: 無法保存
- **WHEN** 資料庫無法寫入
- **THEN** 系統回應 5xx，且不開始執行

#### Scenario: 保存後程式中止
- **WHEN** 事件已保存但尚未開始執行時程式中止，並在事件發生後 10 分鐘內重新啟動
- **THEN** 系統處理該事件

#### Scenario: 重新啟動時事件已過久
- **WHEN** 重新啟動時，尚未開始的事件已發生超過 10 分鐘
- **THEN** 系統不執行該事件，並建立一則說明訊息未處理的待領結果

### Requirement: 事件去重
系統 SHALL 以 `webhookEventId` 去重，同一事件 MUST 最多觸發一次執行，重新啟動後亦同。

#### Scenario: LINE 重送事件
- **WHEN** 收到 `webhookEventId` 已保存過的事件
- **THEN** 系統回應 200，且不重複執行

### Requirement: 支援的訊息範圍
系統 SHALL 只處理擁有者在一對一聊天中的文字訊息與 postback。擁有者傳送其他類型的訊息時，MUST 回覆目前不支援；來自群組與多人聊天室的事件 MUST 被忽略。

#### Scenario: 傳送圖片
- **WHEN** 擁有者在一對一聊天傳送圖片
- **THEN** 系統以 reply 說明目前只支援文字，且不啟動 agent

#### Scenario: 群組訊息
- **WHEN** OA 所在的群組中有人傳送訊息，包含擁有者本人
- **THEN** 系統不回覆，也不啟動 agent

