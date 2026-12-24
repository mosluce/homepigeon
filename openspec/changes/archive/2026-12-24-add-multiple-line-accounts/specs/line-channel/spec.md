## MODIFIED Requirements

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
- **THEN** 系統不儲存，保留原本的憑證與配對，並引導以新增的方式連結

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
