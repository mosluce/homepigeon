# owner-pairing Specification

## Purpose
能傳訊息給 agent 等於能操作這台電腦，因此預設拒絕所有人，只接受以本機主控台產生的一次性配對碼完成綁定的單一擁有者。
## Requirements
### Requirement: 預設拒絕
系統 SHALL 在官方帳號完成配對前，不執行任何來自它的指令；配對後 MUST 只接受該帳號所配對的 LINE user ID。

#### Scenario: 陌生人傳送訊息
- **WHEN** 非擁有者傳送訊息給 OA
- **THEN** 系統不啟動 agent、不回覆，且不保存訊息內容

#### Scenario: 尚未配對
- **WHEN** OA 尚未配對，收到不是有效配對碼的訊息
- **THEN** 系統不啟動 agent，也不回覆，即使其他 OA 已經配對

### Requirement: 以配對碼綁定
系統 SHALL 只能從本機 console 為指定的 OA 產生配對碼。配對碼 MUST 由密碼學安全亂數產生、至少 40 bits、10 分鐘後失效、只能使用一次，且只在該 OA 有效。在一對一聊天傳送有效配對碼的 LINE 帳號成為該 OA 的擁有者。

#### Scenario: 配對成功
- **WHEN** 使用者在有效期間內將配對碼傳給指定的 OA
- **THEN** 該帳號成為擁有者，LINE 與 console 都顯示配對完成，且配對碼不會傳給 agent

#### Scenario: 傳給另一個 OA
- **WHEN** 使用者把「工作助手」的配對碼傳給尚未配對的「程式助手」
- **THEN** 兩個 OA 都不建立配對

#### Scenario: 配對碼過期或已使用
- **WHEN** 收到已過期或已使用的配對碼
- **THEN** 系統不建立配對

#### Scenario: 連續猜測
- **WHEN** 配對碼有效期間累計收到 10 次錯誤嘗試
- **THEN** 該配對碼失效，console 提示重新產生

### Requirement: 單一擁有者
系統 SHALL 在每個 OA 同時只接受一個配對的 LINE 帳號，且只供安裝 homepigeon 的擁有者本人使用。Console MUST 在配對時說明不能讓其他人配對。更換配對 MUST 由 console 明確確認，並 MUST 在新配對成功時才取代舊帳號。

#### Scenario: 配對第二個 OA
- **WHEN** 擁有者為第二個 OA 產生配對碼
- **THEN** console 說明只能配對自己的 LINE 帳號，以及讓其他人配對的後果

#### Scenario: 更換擁有者
- **WHEN** 擁有者在 console 確認更換一個 OA 的配對，且新帳號完成配對
- **THEN** 舊帳號在該 OA 立即失去權限，其執行中的工作被取消，且其對話與待領結果不會提供給新帳號；其他 OA 不受影響

#### Scenario: 解除配對
- **WHEN** 擁有者在 console 解除一個 OA 的配對
- **THEN** 系統取消該 OA 執行中的工作，並讓它回到拒絕所有人的狀態；其他 OA 不受影響

