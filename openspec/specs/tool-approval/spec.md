# tool-approval Specification

## Purpose
把 agent 的權限請求連同完整內容交給擁有者在 LINE 或主控台決定。除非擁有者開啟了自動允許（見 `approval-grants`），每次同意只對那一次有效，沒有回應或無法確認時一律拒絕。
## Requirements
### Requirement: 轉送權限請求
系統 SHALL 將 agent 無法自行決定、且不在自動允許範圍內的權限請求交給擁有者。請求 MUST 顯示 tool 名稱與實際輸入；內容過長而截短時 MUST 明確標示，並可在 console 檢視完整內容。

#### Scenario: 還有可用的 reply token
- **WHEN** 等待時限內出現權限請求，且原訊息的 reply token 尚未使用
- **THEN** 使用者收到請求內容與「允許一次」、「這次工作都允許」、「1 小時內都允許」、「拒絕」按鈕

#### Scenario: 處理中訊息已送出
- **WHEN** reply token 用完後才出現權限請求，且 push 未開啟
- **THEN** 請求保留等待，使用者點擊「查看結果」或傳送任何訊息時會收到該請求

#### Scenario: 已開啟權限請求通知
- **WHEN** 沒有可用的 reply token，且擁有者已開啟權限請求的 push 通知
- **THEN** 系統以 push 送出請求與按鈕

#### Scenario: 內容被截短
- **WHEN** 待核准的指令長度超過 LINE 可顯示的範圍
- **THEN** 訊息標示內容已截短，並引導至本機 console 檢視全文

### Requirement: 無法確認時一律拒絕
系統 SHALL 在請求逾時（預設 10 分鐘）、broker 無法連線或回應格式錯誤時拒絕該請求。

#### Scenario: 逾時
- **WHEN** 擁有者 10 分鐘內沒有決定
- **THEN** 該次 tool call 被拒絕，且結果中說明因逾時未執行

#### Scenario: broker 中止
- **WHEN** 等待核准期間 broker 中止
- **THEN** 該次 tool call 不會執行

### Requirement: 不沿用略過權限的模式
系統 SHALL 在每次執行時明確指定需要詢問權限的模式，MUST NOT 沿用使用者 CLI 設定中略過權限檢查的預設模式。自動允許 MUST 由擁有者明確開啟：在通道中只能針對權限請求開啟，且 MUST NOT 提供永久的選項；沒有期限的 yolo 模式只能在 console 開啟。使用者既有的 allow 與 deny 規則及 hooks 仍然有效，console MUST 說明此行為。

#### Scenario: 使用者的 CLI 預設略過權限
- **WHEN** 使用者的 `claude` 設定預設為 `bypassPermissions`，且沒有開啟自動允許或 yolo 模式
- **THEN** 由 broker 啟動的執行仍會就未預先允許的操作請求核准

#### Scenario: 已有 allow 規則
- **WHEN** 使用者的 CLI 設定已允許某個 tool
- **THEN** 該 tool 直接執行，不另外詢問

### Requirement: 核准只對選擇的範圍有效
系統 SHALL 以不可猜測的識別碼代表每個請求，且只接受擁有者的決定。每個請求 MUST 只能決定一次，允許時 MUST 以原始輸入執行。核准 MUST NOT 超出擁有者選擇的範圍。

#### Scenario: 允許一次
- **WHEN** 擁有者點擊「允許一次」
- **THEN** 該次 tool call 以顯示的輸入執行，後續請求仍需另外核准

#### Scenario: 拒絕
- **WHEN** 擁有者點擊「拒絕」
- **THEN** 該次 tool call 不執行，agent 得知被拒絕並可繼續

#### Scenario: 重複或過期的按鈕
- **WHEN** 擁有者點擊已決定、已逾時或所屬工作已結束的請求按鈕
- **THEN** 系統告知該請求已失效，不改變任何結果

#### Scenario: 以文字回覆
- **WHEN** 擁有者在請求等待時傳送「允許」或任一按鈕的文字，而非點擊按鈕
- **THEN** 系統不視為核准，並重新顯示待處理的請求

#### Scenario: 升級前送出的按鈕
- **WHEN** 擁有者點擊舊版送出、仍在等待的「允許」按鈕
- **THEN** 只允許該次 tool call

