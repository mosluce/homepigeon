## ADDED Requirements

### Requirement: 顯示與關閉自動允許
Console SHALL 在狀態頁分別顯示每個官方帳號目前的自動允許、範圍與剩餘時間，並顯示每個開啟 yolo 模式的 agent，讓擁有者關閉。除了 yolo 模式，console MUST NOT 提供開啟自動允許的方式；在 console 決定權限請求時只能允許一次或拒絕。

#### Scenario: 從 console 關閉
- **WHEN** 工作執行期間擁有者在 console 關閉自動允許
- **THEN** 工作繼續執行，下一個請求恢復詢問

#### Scenario: 在狀態頁關閉 yolo 模式
- **WHEN** yolo 模式開啟，擁有者在狀態頁按下「恢復詢問」
- **THEN** yolo 模式關閉，該 agent 頁面的核取方塊也變為未勾選

#### Scenario: 在 console 決定請求
- **WHEN** 狀態頁有等待中的權限請求
- **THEN** 頁面只提供「允許這一次」與「拒絕」

#### Scenario: 顯示時剛好到期
- **WHEN** 擁有者點擊關閉時，自動允許已經失效
- **THEN** 頁面說明目前沒有自動允許，不顯示為錯誤
