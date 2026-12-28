# agent-profiles Specification

## Purpose
讓擁有者建立與管理多個 agent，各有名稱、平台與工作目錄，並選擇由哪一個回覆官方帳號。更換 agent 時停止原本的工作並開始新的對話，讓擁有者隨時知道是誰在回覆。
## Requirements
### Requirement: 管理 agent
Console SHALL 讓擁有者建立、修改與移除多個 agent。每個 agent MUST 有不重複的名稱、一個平台與一個工作目錄；多個 agent 可以使用同一個平台。平台在建立後 MUST NOT 更改。

#### Scenario: 建立第二個 agent
- **WHEN** 擁有者已有使用 Codex 的 agent，再以 Claude Code 與另一個工作目錄建立 agent
- **THEN** 兩個 agent 都出現在清單，原本的 agent 與它的對話不受影響

#### Scenario: 名稱重複
- **WHEN** 擁有者輸入空白或已使用的名稱
- **THEN** 系統不儲存並說明原因

#### Scenario: 說明看得到的範圍
- **WHEN** 擁有者建立或查看 agent
- **THEN** 頁面說明它是否使用沙箱；沒有沙箱時，說明它可能讀得到其他 agent 與這台電腦上的其他檔案

### Requirement: 移除 agent
系統 SHALL 在移除 agent 時保留它的執行紀錄。正在回覆官方帳號的 agent MUST NOT 被移除。系統 MUST NOT 刪除工作目錄中的檔案，也 MUST NOT 登出平台。

#### Scenario: 移除沒有使用的 agent
- **WHEN** 擁有者確認移除沒有被指派的 agent
- **THEN** 它從清單消失，過去的執行紀錄仍可查看，工作目錄與登入狀態不變

#### Scenario: agent 正在使用
- **WHEN** 擁有者要移除正在回覆官方帳號的 agent
- **THEN** 系統拒絕並說明要先改由其他 agent 回覆

### Requirement: 指定回覆官方帳號的 agent
系統 SHALL 讓擁有者在 console 為 LINE 官方帳號選擇一個 agent，更換時 MUST NOT 需要重新配對或重新連線。更換後的訊息 MUST 只由新的 agent 執行。

#### Scenario: 更換 agent
- **WHEN** 擁有者把官方帳號從「程式」改為「工作」，再傳送訊息
- **THEN** 訊息以新的對話在「工作」的工作目錄中執行，擁有者被告知現在由「工作」回覆

#### Scenario: 選到尚未登入的 agent
- **WHEN** 擁有者選擇的 agent 所屬平台尚未安裝或登入
- **THEN** console 顯示需要處理的項目與方式

### Requirement: 更換時停止原本的工作
更換 agent 時系統 SHALL 停止原本 agent 執行中與排隊中的工作、讓它待核准的請求失效，並清除對話。有未完成的工作時 MUST 先說明影響並取得擁有者確認。原本 agent 的所有 process 結束之前，MUST NOT 開始新 agent 的工作。

#### Scenario: 有工作正在執行
- **WHEN** 「程式」有一個執行中與兩個排隊中的工作，擁有者選擇「工作」並確認
- **THEN** 「程式」與它的子程序在 10 秒內全部結束，排隊中的工作不會執行，擁有者被告知停止了三個工作

#### Scenario: 沒有確認
- **WHEN** 擁有者看到停止工作的說明後取消
- **THEN** 官方帳號仍由「程式」回覆，工作與對話不受影響

#### Scenario: 按下先前的核准按鈕
- **WHEN** 更換後，擁有者在 LINE 按下「程式」先前請求的「允許」
- **THEN** 系統說明請求已失效，不執行任何操作

#### Scenario: 已完成但尚未送達的結果
- **WHEN** 「程式」的結果在更換前已完成，但擁有者還沒有領取
- **THEN** 結果仍可領取

#### Scenario: 換回原本的 agent
- **WHEN** 擁有者換到「工作」後又換回「程式」
- **THEN** 「程式」以新的對話開始

#### Scenario: 選擇相同的 agent
- **WHEN** 擁有者選擇目前已經負責回覆的 agent
- **THEN** 工作與對話不受影響

### Requirement: 看得出是哪一個 agent
`/status`、LINE 與 console 的權限請求，以及 console 的執行紀錄 SHALL 顯示 agent 的名稱。

#### Scenario: 權限請求
- **WHEN** 「程式」要求執行需要核准的操作
- **THEN** LINE 與 console 顯示的請求都標明來自「程式」

#### Scenario: 查詢狀態
- **WHEN** 官方帳號由「工作」回覆，擁有者傳送 `/status`
- **THEN** 回覆標明目前的 agent 是「工作」，以及它是否正在執行

#### Scenario: agent 已移除
- **WHEN** 擁有者查看已移除的 agent 過去的紀錄
- **THEN** 紀錄仍在，並顯示該 agent 已移除

### Requirement: 升級時保留既有設定
升級時系統 SHALL 以既有的平台與工作目錄自動建立一個 agent，並指派給既有的官方帳號。MUST NOT 要求重新登入、配對或設定 LINE。

#### Scenario: 已完成設定
- **WHEN** 已使用 Codex 完成設定的擁有者升級，並從 LINE 傳送訊息
- **THEN** 訊息在相同的工作目錄中執行，並接續升級前的對話

#### Scenario: 設定到一半
- **WHEN** 只選了平台、還沒選工作目錄的擁有者升級
- **THEN** 設定從尚未完成的步驟繼續

#### Scenario: 升級失敗
- **WHEN** 資料庫升級途中失敗
- **THEN** 原本的資料維持不變，並留有升級前的備份

