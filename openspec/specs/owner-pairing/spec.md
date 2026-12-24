# owner-pairing Specification

## Purpose
能傳訊息給 agent 等於能操作這台電腦，因此預設拒絕所有人，只接受以本機主控台產生的一次性配對碼完成綁定的單一擁有者。

## Requirements
### Requirement: 預設拒絕
系統 SHALL 在配對完成前不執行任何來自 LINE 的指令；配對後 MUST 只接受擁有者的 LINE user ID。

#### Scenario: 陌生人傳送訊息
- **WHEN** 非擁有者傳送訊息給 OA
- **THEN** 系統不啟動 agent、不回覆，且不保存訊息內容

#### Scenario: 尚未配對
- **WHEN** broker 尚無擁有者，收到不是有效配對碼的訊息
- **THEN** 系統不啟動 agent，也不回覆

### Requirement: 以配對碼綁定
系統 SHALL 只能從本機 console 產生配對碼。配對碼 MUST 由密碼學安全亂數產生、至少 40 bits、10 分鐘後失效且只能使用一次。在一對一聊天傳送有效配對碼的 LINE 帳號成為擁有者。

#### Scenario: 配對成功
- **WHEN** 使用者在有效期間內將配對碼傳給 OA
- **THEN** 該帳號成為擁有者，LINE 與 console 都顯示配對完成，且配對碼不會傳給 agent

#### Scenario: 配對碼過期或已使用
- **WHEN** 收到已過期或已使用的配對碼
- **THEN** 系統不建立配對

#### Scenario: 連續猜測
- **WHEN** 配對碼有效期間累計收到 10 次錯誤嘗試
- **THEN** 該配對碼失效，console 提示重新產生

### Requirement: 單一擁有者
系統 SHALL 同時只有一個擁有者。更換擁有者 MUST 由 console 明確確認，並 MUST 在新配對成功時才取代舊擁有者。

#### Scenario: 更換擁有者
- **WHEN** 擁有者在 console 確認更換，且新帳號完成配對
- **THEN** 舊帳號立即失去權限，其執行中的工作被取消，且其對話與待領結果不會提供給新帳號

#### Scenario: 解除配對
- **WHEN** 擁有者在 console 解除配對
- **THEN** 系統取消執行中的工作，並回到拒絕所有人的狀態

