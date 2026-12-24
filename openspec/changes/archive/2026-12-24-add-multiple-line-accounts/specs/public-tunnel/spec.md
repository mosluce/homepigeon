## MODIFIED Requirements

### Requirement: 同步 LINE webhook URL
系統 SHALL 以同一個公開 URL 供所有 OA 使用，每個 OA 有自己的 webhook 路徑。公開 URL 改變時 MUST 更新每個 OA 的 webhook URL，並以 LINE 的測試功能驗證。若 OA 已設定不是由 broker 設定的 webhook URL，MUST 先顯示原 URL 並取得擁有者同意才覆寫，且同意只適用於該 OA。

#### Scenario: URL 改變
- **WHEN** quick tunnel 重新啟動而取得新的 URL
- **THEN** 系統更新每個 OA 的 webhook URL，並在各自測試通過後將狀態顯示為連線中

#### Scenario: 其中一個無法更新
- **WHEN** 公開 URL 改變，而其中一個 OA 的 access token 已失效
- **THEN** 其他 OA 完成更新並恢復收發，只有該 OA 顯示需要處理

#### Scenario: 已有其他 webhook
- **WHEN** OA 已指向其他服務的 webhook URL
- **THEN** 系統顯示原 URL 並要求確認，同意前不覆寫，同意後保留原 URL 供擁有者查閱

#### Scenario: OA 未啟用 webhook
- **WHEN** LINE 回報該 OA 未啟用「Use webhook」
- **THEN** console 說明如何在 LINE Official Account Manager 開啟
