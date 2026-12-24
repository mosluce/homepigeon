# public-tunnel Specification

## Purpose
提供 LINE 可以到達的公開網址，而且只公開 webhook 與健康檢查，不公開主控台。網址變動時同步到 LINE，並持續監控連線，在中斷後自動恢復。
## Requirements
### Requirement: 公開 URL 的來源
系統 SHALL 支援三種公開 URL 來源：cloudflared quick tunnel、使用者的 cloudflared named tunnel，以及使用者自備的 HTTPS URL。選擇 quick tunnel 時，console MUST 說明它適合試用，不保證可用性。

#### Scenario: 使用 quick tunnel
- **WHEN** 擁有者選擇 quick tunnel
- **THEN** 系統啟動 cloudflared 並取得公開 URL，不需要 Cloudflare 帳號

#### Scenario: 使用自備 URL
- **WHEN** 擁有者填入自備的 HTTPS URL
- **THEN** 系統不啟動 cloudflared，並驗證該 URL 能連到本機 webhook

### Requirement: 取得 cloudflared
系統 SHALL 優先使用已安裝的 cloudflared。未安裝時，MUST 在擁有者同意後才從官方 release 下載固定版本，且 MUST 在執行前驗證 SHA-256。

#### Scenario: 同意下載
- **WHEN** 電腦沒有 cloudflared，擁有者同意下載
- **THEN** 系統下載符合平台與架構的檔案，驗證通過後存放於 broker 的資料目錄

#### Scenario: 雜湊不符
- **WHEN** 下載檔案的 SHA-256 與內建值不同
- **THEN** 系統刪除該檔案、不執行它，並回報錯誤

### Requirement: 只公開 webhook
公開 URL SHALL 只能存取 LINE webhook 與不含敏感資訊的健康檢查。Console 與權限核准介面 MUST NOT 能經由 tunnel 存取。

#### Scenario: 從外部存取 console
- **WHEN** 有人透過公開 URL 要求 console 的任何路徑
- **THEN** 系統回應 404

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

### Requirement: 監控與恢復
系統 SHALL 定期從公開 URL 檢查連線，並在 tunnel 中斷時以漸增的間隔重新啟動。broker 結束時 MUST 一併結束它啟動的 cloudflared。

#### Scenario: tunnel 中斷
- **WHEN** cloudflared 異常結束
- **THEN** 系統自動重新啟動它，console 在恢復前顯示離線

#### Scenario: 網址沒有生效
- **WHEN** cloudflared 回報已連線，但公開 URL 無法連到本機
- **THEN** 系統不顯示為連線中，說明網址沒有生效，並以較長的間隔重試

#### Scenario: 從休眠恢復
- **WHEN** 電腦從休眠喚醒且網路恢復
- **THEN** 系統在 2 分鐘內恢復連線，不需使用者操作

