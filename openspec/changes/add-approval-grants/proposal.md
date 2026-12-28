## Why

Agent 每個需要權限的操作都要在 LINE 按一次「允許」，一件工作可能要按很多次；人不在手機旁時，請求逾時就會被拒絕，工作做不完。擁有者需要能一次同意一段範圍，讓 agent 自己跑完。

## What Changes

- LINE 的權限請求改為四個按鈕：「允許一次」、「這次工作都允許」、「1 小時內都允許」、「拒絕」。
- 選擇後兩者時，範圍內的後續請求由 broker 自動允許，不再詢問。這等同於該範圍內的 yolo 模式。
- 自動允許的操作逐一留下紀錄，並與擁有者親自決定的區分；工作結果註明自動允許了幾個操作。
- 這兩種自動允許只能從 LINE 的權限請求開啟。Console 可以隨時關閉，LINE 的 `/stop` 也會關閉。
- Console 的 agent 頁面新增「yolo 模式」核取方塊，每個 agent 分開設定，預設不勾。勾選後，該 agent 的所有操作都自動允許，不論工作從哪裡來，直到取消勾選。
- `/status` 與 console 顯示目前的自動允許與剩餘時間。
- **BREAKING**（規格）：取消「MVP 不提供略過所有權限檢查的選項」與「每次核准只對單次請求有效」的限制，也放寬「任何放寬都必須在本機操作」的專案原則。

### 不在範圍內

- 排程、hook 等背景工作，以及它們的預先授權。這類工作不是由擁有者的訊息觸發，須先釐清 `docs/compliance.md` 的條款問題
- 從 LINE 永久允許，或自訂時間長度
- 依工具、指令或目錄設定的允許規則
- 不經權限請求、直接以指令開啟自動允許
- 使用 agent 自己的略過模式（`bypassPermissions`、`danger-full-access`）
- 作業系統層級的沙箱

## Capabilities

### New Capabilities

- `approval-grants`: 一次同意一段範圍的操作，包括範圍、失效條件、yolo 模式、紀錄與顯示

### Modified Capabilities

- `tool-approval`: 請求的按鈕、核准的範圍，以及略過權限的限制
- `local-console`: 顯示與關閉自動允許
- `console-ui`: agent 的設定多一項 yolo 模式

`codex-agent` 的「由擁有者核准」不變：擁有者選擇的範圍也是擁有者的同意。

## Impact

- `broker`：按鈕、決定流程、`/stop`、`/status`、結果文字
- `store`：新的 migration，紀錄請求是否為自動允許
- `engine`：更換工作目錄、agent 或擁有者時結束自動允許
- `console`：狀態頁與執行紀錄
- `docs/security.md`、`README.md`、`CHANGELOG.md`、`openspec/config.yaml`
- `agent-claude`、`agent-codex` 的啟動參數與 `channel-line` 不變；沒有新的相依套件
