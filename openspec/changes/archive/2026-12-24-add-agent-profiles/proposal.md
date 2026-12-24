## Why

homepigeon 目前只有一個全域的 agent 選擇與一個工作目錄。想同時使用 Claude Code 和 Codex 的擁有者，每次都要在設定改來改去，也看不到另一個是否仍可使用。之後要支援多個官方帳號與多個各自獨立的 agent，也需要先有「agent」這個可以被指定的對象。

## What Changes

- Claude Code 與 Codex 可以**同時**保持安裝並登入，主控台分別顯示狀態，也各自有登入按鈕。
- 新增「agent」：由擁有者命名，包含使用的平台與工作目錄。可以建立多個，也可以有多個使用同一個平台。
- LINE 官方帳號從這些 agent 中選一個負責回覆。更換時不必重新設定或配對。
- 更換負責回覆的 agent 時，停止原本 agent 執行中與排隊中的工作，並開始新的對話。有未完成的工作時，先說明影響並取得確認。
- `/status`、權限請求與執行紀錄會標明是哪一個 agent。
- 既有使用者升級時，自動以目前的平台與工作目錄建立一個 agent，並保留對話。

### 不在範圍內

- 多個 LINE 官方帳號，以及不同官方帳號的 agent 同時執行、互不等待（下一個 change：`add-multiple-line-accounts`）。這次只有一個官方帳號，同一時間只有一個 agent 在回覆
- 限制可讀取範圍的沙箱與共享資料夾（再下一個 change）。在那之前 agent 之間**沒有隔離**
- 換回原本的 agent 時接續先前的對話
- 在 LINE 聊天室內切換 agent
- 同一個平台登入多個帳號
- Claude Code 與 Codex 以外的平台

## Capabilities

### New Capabilities

- `agent-profiles`: 建立、修改與移除 agent，指定由哪一個回覆官方帳號，以及升級時的轉換

### Modified Capabilities

- `agent-choice`: 從只能選用一個平台，改為可以同時使用多個，各自安裝與登入
- `agent-runner`: 工作目錄改為屬於個別 agent，更換 agent 時開始新的對話

## Impact

- `store`: 新的資料庫格式，新增 agent 與指派的資料表，工作記下所屬的 agent。升級前會自動備份；升級後不能直接換回舊版程式
- `core`、`broker`: 每個工作依它的 agent 決定平台與工作目錄，不再讀取全域設定
- `engine`: 目前單一的 agent 狀態與登入流程，改為每個平台一份
- `console`: 設定頁分為平台、agent 與官方帳號三個部分
- 文件：安裝、LINE 設定、安全說明與變更紀錄
- 沒有新的外部相依套件，也不改變經手資料與憑證的方式
