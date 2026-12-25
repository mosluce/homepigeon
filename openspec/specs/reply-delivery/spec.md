# reply-delivery Specification

## Purpose
把 agent 的結果送回 LINE 聊天室，優先使用不計費的 reply，保留還沒有送達的結果供擁有者領取，並把內容轉成適合 LINE 顯示的格式與長度。
## Requirements
### Requirement: reply 優先
系統 SHALL 以 reply message 送出所有回應，每個 reply token MUST 最多使用一次。除非擁有者已開啟 push 通知，系統 MUST NOT 呼叫任何計入 LINE 訊息額度的 API。

#### Scenario: 在等待時限內完成
- **WHEN** agent 在等待時限（預設 50 秒，自收到 webhook 起算）內完成
- **THEN** 系統以該訊息的 reply token 送出結果

#### Scenario: push 未開啟
- **WHEN** push 通知未開啟，且沒有可用的 reply token
- **THEN** 系統將結果保留為待領結果，不呼叫 push

### Requirement: 處理中提示
系統 SHALL 在開始處理擁有者的訊息時顯示 LINE loading 動畫，並在等待期間視需要延續。到達等待時限仍未完成時，MUST 以 reply token 送出處理中訊息，並附上「查看結果」postback 按鈕。

#### Scenario: 超過等待時限
- **WHEN** 執行到達等待時限仍未完成
- **THEN** 使用者收到處理中訊息與「查看結果」按鈕，執行繼續進行

#### Scenario: 完成後查看
- **WHEN** 執行已完成，使用者點擊「查看結果」
- **THEN** 系統以該 postback 的 reply token 送出結果

#### Scenario: 尚未完成就查看
- **WHEN** 執行仍在進行，使用者點擊「查看結果」
- **THEN** 系統顯示 loading 動畫並重新等待，到達等待時限時再次送出處理中訊息與按鈕

#### Scenario: loading 動畫失敗
- **WHEN** LINE 拒絕 loading 請求
- **THEN** 執行與送達不受影響

### Requirement: 待領結果
系統 SHALL 持久保存尚未送達的結果，直到 LINE 接受送出或超過保留期限（預設 7 天）。擁有者的任何新訊息或 postback 所帶來的 reply token MUST 可用於送出待領結果，且 MUST 依產生順序送出。

#### Scenario: 改以新訊息取得結果
- **WHEN** 有一則待領結果，而擁有者沒有點按鈕，直接傳送新訊息
- **THEN** 系統先以新訊息的 reply token 送出待領結果，新訊息仍會執行，其結果附按鈕或以待領結果提供

#### Scenario: reply token 被拒絕
- **WHEN** LINE 回報 reply token 無效
- **THEN** 結果保留為待領結果，且不遺失

#### Scenario: 不確定是否送達
- **WHEN** 送出 reply 時連線中斷，無法得知 LINE 是否已接受
- **THEN** 系統保留結果並標示為可能重複，下次送出時附上此說明

#### Scenario: 重複點擊按鈕
- **WHEN** 使用者點擊已送達結果的「查看結果」按鈕
- **THEN** 系統再次送出同一份結果，不重新執行 agent

### Requirement: 選擇性的 push 通知
系統 SHALL 為每個 OA 提供預設關閉的 push 通知設定，選項為關閉、只通知權限請求、通知權限請求與完成。開啟時 console MUST 說明 push 會消耗該 OA 的訊息額度。

#### Scenario: 開啟完成通知
- **WHEN** 擁有者已開啟 OA 的完成通知，且執行在處理中訊息送出後才完成
- **THEN** 系統以 push 送出結果

#### Scenario: 只有其中一個開啟
- **WHEN** 只有「程式助手」開啟通知，而「工作助手」的工作完成
- **THEN** 系統不為「工作助手」呼叫 push，結果保留為待領結果

#### Scenario: 額度用盡
- **WHEN** LINE 因額度用盡而拒絕 push
- **THEN** 結果保留為待領結果，console 顯示是哪一個 OA 的額度用盡

### Requirement: 文字格式與長度
系統 SHALL 將 agent 的 Markdown 轉為適合 LINE 的純文字，並保留程式碼內容與 URL。單則文字與單次訊息數 MUST 符合 LINE 限制，切分時 MUST NOT 破壞字元。單次 reply 放不下時，MUST 提供「繼續」按鈕取得後續內容。

#### Scenario: 超過單則長度
- **WHEN** 結果超過 LINE 單則文字上限，但單次 reply 放得下
- **THEN** 系統切成多則訊息，在同一次 reply 依序送出

#### Scenario: 超過單次 reply
- **WHEN** 結果超過單次 reply 可容納的內容
- **THEN** 系統送出前段內容與「繼續」按鈕，點擊後以新的 reply token 送出下一段

#### Scenario: 切分點落在 emoji
- **WHEN** 切分位置落在由多個 code unit 組成的 emoji 中間
- **THEN** 該 emoji 完整保留在其中一則訊息

