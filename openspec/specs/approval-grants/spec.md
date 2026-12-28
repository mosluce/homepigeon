# approval-grants Specification

## Purpose
讓擁有者不必逐次核准：在 LINE 允許這次工作或 1 小時內的請求，或在主控台為個別 agent 開啟 yolo 模式。每個自動允許的操作都留下紀錄，擁有者可以隨時恢復詢問。
## Requirements
### Requirement: 選擇允許的範圍
系統 SHALL 讓擁有者在 LINE 的權限請求上選擇只允許一次、允許這次工作的所有操作，或允許一小時內的所有操作。自動允許 MUST 只適用於該請求所屬的官方帳號。後兩者 MUST 只能由擁有者決定一個等待中的請求時開啟，且範圍內的後續請求 SHALL 自動允許而不詢問。以下的「自動允許」不含 yolo 模式，除非另外說明。

#### Scenario: 這次工作都允許
- **WHEN** 擁有者點擊「這次工作都允許」
- **THEN** 該請求與同一次執行的其他請求都被允許，下一則訊息觸發的工作仍會詢問

#### Scenario: 1 小時內都允許
- **WHEN** 擁有者點擊「1 小時內都允許」，並在一小時內於同一個工作目錄送出另一則訊息
- **THEN** 兩次執行的請求都自動允許

#### Scenario: 同時有其他請求在等待
- **WHEN** 同一次執行有兩個請求在等待，擁有者在其中一個點擊「這次工作都允許」
- **THEN** 兩個請求都被允許

#### Scenario: 多個官方帳號
- **WHEN** 擁有者在一個官方帳號點擊「1 小時內都允許」，另一個官方帳號的工作也提出請求
- **THEN** 另一個帳號的請求仍會詢問

#### Scenario: 已失效的按鈕
- **WHEN** 擁有者在已決定、已逾時或工作已結束的請求上點擊「1 小時內都允許」
- **THEN** 系統告知該請求已失效，且不開啟自動允許

#### Scenario: agent 向擁有者提問
- **WHEN** 自動允許期間，agent 使用需要擁有者回答、而非只需許可的工具
- **THEN** 系統不自動允許，仍將內容送給擁有者

#### Scenario: agent 自己的 deny 規則
- **WHEN** 自動允許期間，agent 要執行使用者以 deny 規則禁止的操作
- **THEN** 該操作仍不執行

### Requirement: 自動允許會失效
自動允許 SHALL 在範圍結束時失效，之後的請求 MUST 恢復詢問。一小時 MUST 包含電腦睡眠的時間，且 MUST NOT 因調整系統時間而延長。更換工作目錄、agent 或擁有者 MUST 結束一小時的允許；重新啟動 homepigeon MUST 結束所有自動允許。

#### Scenario: 執行途中滿一小時
- **WHEN** 工作執行期間，一小時的允許到期
- **THEN** 工作繼續執行，下一個請求在 LINE 詢問擁有者

#### Scenario: 電腦睡眠
- **WHEN** 開啟一小時的允許後，電腦睡眠兩小時再喚醒
- **THEN** 下一個請求會詢問擁有者

#### Scenario: 更換後又換回來
- **WHEN** 一小時內擁有者更換工作目錄，再換回原本的目錄
- **THEN** 下一個請求會詢問擁有者

#### Scenario: 設定已變更才按下
- **WHEN** 工作執行期間擁有者更換了 agent 的工作目錄，之後才在該工作的請求上點擊「1 小時內都允許」
- **THEN** 只有該次工作自動允許，下一次工作仍會詢問

#### Scenario: 重新啟動
- **WHEN** 一小時內 homepigeon 重新啟動
- **THEN** 下一個請求會詢問擁有者

### Requirement: 隨時可以關閉
擁有者 SHALL 能以 LINE 的 `/stop` 或 console 關閉一個官方帳號的所有自動允許。關閉完成後 MUST NOT 再有請求被自動允許。

#### Scenario: 沒有工作時傳送 /stop
- **WHEN** 一小時的允許仍有效且沒有執行中的工作，擁有者傳送 `/stop`
- **THEN** 自動允許結束，系統回覆已恢復詢問

#### Scenario: 執行中傳送 /stop
- **WHEN** 工作執行期間擁有者傳送 `/stop`
- **THEN** 工作停止，且所有自動允許結束

### Requirement: yolo 模式
系統 SHALL 為每個 agent 提供 yolo 模式，開啟時自動允許該 agent 的所有權限請求，不論工作從哪裡來，包含已在等待的請求。它 MUST 預設關閉，MUST 只能在 console 開啟或關閉，且 SHALL 維持到擁有者關閉為止。解除或更換一個官方帳號的擁有者，或移除該帳號，MUST 關閉回覆它的 agent 的 yolo 模式。關閉 yolo 模式 MUST 一併結束該 agent 的自動允許。選擇回覆的 agent 時，console SHALL 標明哪些 agent 開啟了它。需要擁有者回答的提問 MUST NOT 自動允許。

#### Scenario: 預設
- **WHEN** 擁有者安裝或升級後沒有開啟 yolo 模式
- **THEN** 權限請求仍會詢問擁有者

#### Scenario: 開啟時已有請求在等待
- **WHEN** 有請求等待決定，擁有者在 console 開啟 yolo 模式
- **THEN** 該請求被允許，之後的請求也不再詢問

#### Scenario: 重新啟動、更換目錄或 /stop
- **WHEN** yolo 模式開啟時，homepigeon 重新啟動、agent 的工作目錄更換，或擁有者傳送 `/stop`
- **THEN** yolo 模式仍然開啟

#### Scenario: 關閉
- **WHEN** 工作執行期間擁有者關閉 yolo 模式
- **THEN** 工作繼續執行，下一個請求恢復詢問

#### Scenario: 多個 agent
- **WHEN** 一個 agent 開啟了 yolo 模式，另一個 agent 提出請求，或擁有者新增 agent
- **THEN** 另一個與新增的 agent 仍會詢問

#### Scenario: 同一個 agent 回覆多個官方帳號
- **WHEN** 開啟 yolo 模式的 agent 回覆兩個官方帳號
- **THEN** 從兩個帳號觸發的請求都自動允許，關閉後都恢復詢問

#### Scenario: 解除配對後重新配對
- **WHEN** yolo 模式開啟時解除配對，之後有帳號完成配對
- **THEN** 回覆該帳號的 agent 的 yolo 模式為關閉

### Requirement: 自動允許的操作可以追查
系統 SHALL 記錄每個自動允許（包含 yolo 模式）的操作的工具、輸入與依據的範圍，並與擁有者親自決定的區分。工作結果 MUST 註明自動允許的操作數，`/status` MUST 顯示目前的範圍與剩餘時間。

#### Scenario: 工作結果
- **WHEN** 一次執行中有 5 個操作被自動允許
- **THEN** 不論成功或失敗，結果都註明自動允許了 5 個操作

#### Scenario: 檢視紀錄
- **WHEN** 擁有者在 console 開啟該次執行的紀錄
- **THEN** 頁面列出每個操作的內容，並標示為自動允許

#### Scenario: 查詢狀態
- **WHEN** 一小時的允許仍有效，擁有者傳送 `/status`
- **THEN** 回覆包含自動允許的剩餘時間
