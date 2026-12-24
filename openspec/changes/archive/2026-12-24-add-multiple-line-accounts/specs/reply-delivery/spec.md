## MODIFIED Requirements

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
