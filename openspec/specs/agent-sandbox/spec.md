# agent-sandbox Specification

## Purpose
限制每個 agent 看得到的檔案：只有自己的工作目錄與擁有者指定的共享資料夾，並如實顯示沙箱是否真的有效。
## Requirements
### Requirement: 限制看得到的範圍
使用沙箱的 agent SHALL 只能讀取自己的工作目錄、指定給它的共享資料夾，以及執行所需的系統檔案、程式與平台設定。限制 MUST 由作業系統執行，並涵蓋 agent 啟動的所有 process，包含指令、hooks 與 MCP server。

#### Scenario: 讀取其他 agent 的工作目錄
- **WHEN** 「工作」使用沙箱，擁有者要它讀取「程式」工作目錄中的檔案
- **THEN** 不論使用檔案工具、指令或 MCP server 都讀不到內容

#### Scenario: 經由連結
- **WHEN** 工作目錄中的 symlink 指向範圍以外的檔案
- **THEN** 讀不到該檔案的內容

#### Scenario: 其他對話的紀錄
- **WHEN** 使用沙箱的 agent 讀取平台保存的對話紀錄
- **THEN** 只讀得到自己工作目錄的紀錄

#### Scenario: homepigeon 的資料
- **WHEN** 工作目錄或共享資料夾以任何方式指向 homepigeon 的資料目錄
- **THEN** agent 讀不到其中的內容

### Requirement: 核准不會放寬沙箱
擁有者允許權限請求 MUST NOT 讓該操作離開沙箱。沙箱也 MUST NOT 使原本需要核准的操作不再詢問。

#### Scenario: 允許讀取範圍以外的檔案
- **WHEN** agent 要求讀取範圍以外的檔案，擁有者按下「允許」
- **THEN** 讀取仍然失敗

#### Scenario: 範圍內的指令
- **WHEN** agent 要在工作目錄中執行需要核准的指令，且沒有自動允許
- **THEN** 仍先詢問擁有者

### Requirement: 自動允許時仍在沙箱內
自動允許（包含 yolo 模式）MUST NOT 放寬沙箱。更改沙箱或共享資料夾 MUST 結束該 agent 一小時的允許，不論是縮小或放寬；yolo 模式 SHALL 維持擁有者的設定。

#### Scenario: yolo 模式
- **WHEN** agent 使用沙箱並開啟 yolo 模式，嘗試讀取範圍以外的檔案
- **THEN** 不詢問擁有者，且讀取失敗

#### Scenario: 一小時內新增資料夾
- **WHEN** 一小時的允許仍有效，擁有者為該 agent 新增共享資料夾
- **THEN** 下一次工作的請求會詢問擁有者

#### Scenario: yolo 模式開啟時關閉沙箱
- **WHEN** agent 已開啟 yolo 模式，擁有者要關閉它的沙箱
- **THEN** console 說明它將能不經詢問讀寫這台電腦上的檔案，確認後才關閉

### Requirement: 不能從沙箱繞出去
使用沙箱的 agent MUST NOT 能請沙箱外的程式代為執行，也 MUST NOT 能修改之後會在沙箱外生效的 agent 設定與 hooks。

#### Scenario: 透過系統服務執行
- **WHEN** agent 在取得核准後，以系統的服務管理工具、其他 App 或 container 執行指令
- **THEN** 指令不會在沙箱外執行

#### Scenario: 修改 hooks
- **WHEN** agent 嘗試在平台設定或工作目錄的設定中加入 hook
- **THEN** 寫入失敗，原本的設定不變

### Requirement: 共享資料夾
Console SHALL 讓擁有者為每個 agent 指定共享資料夾。每個資料夾 MUST 預設為唯讀，由擁有者逐一開放寫入。指定給一個 agent 的資料夾 MUST NOT 讓其他使用沙箱的 agent 看到。

#### Scenario: 新增資料夾
- **WHEN** 擁有者為「工作」新增一個共享資料夾，沒有變更權限
- **THEN** 「工作」可以讀取，不能修改；「程式」看不到

#### Scenario: 開放寫入
- **WHEN** 擁有者為其中一個資料夾開放寫入
- **THEN** 只有那個資料夾可以寫入，其他仍為唯讀

#### Scenario: 範圍太大
- **WHEN** 擁有者選擇檔案系統根目錄、家目錄或它的上層、homepigeon 的資料目錄，或 agent 的設定目錄
- **THEN** 系統不儲存並說明原因

#### Scenario: 資料夾已不存在
- **WHEN** 執行工作時，共享資料夾不存在或改為指向其他位置
- **THEN** 工作不執行，並說明是哪一個資料夾

### Requirement: 顯示實際的狀態
Console SHALL 在這台電腦上實際測試沙箱，通過後才能顯示為使用沙箱。無法使用時 MUST 標示「沒有沙箱」並說明原因，且仍可建立與使用該 agent。測試 MUST NOT 使用 agent 的額度。

#### Scenario: 不支援的平台
- **WHEN** 擁有者在 Windows 建立 agent
- **THEN** 頁面標示「沒有沙箱」，說明它可能讀得到這台電腦上的其他檔案，agent 仍可使用

#### Scenario: Linux 缺少元件
- **WHEN** Linux 上沒有安裝 bubblewrap
- **THEN** 頁面標示「沒有沙箱」並說明安裝方式，安裝後重新檢查即可使用

#### Scenario: 沒有限制網路
- **WHEN** 擁有者查看或開啟沙箱
- **THEN** 頁面說明沙箱不會防止 agent 傳出看得到的內容；使用 Codex 時，另外說明它執行的指令沒有網路

### Requirement: 無法建立時不執行
Agent 設為使用沙箱，但沙箱無法建立時，系統 MUST NOT 執行工作，MUST NOT 改為沒有沙箱執行，並 SHALL 告知擁有者原因。

#### Scenario: 沙箱失效
- **WHEN** 系統更新後沙箱無法啟動，擁有者從 LINE 傳送訊息
- **THEN** agent 不會啟動，LINE 與 console 說明沙箱無法使用

### Requirement: 開啟與關閉
系統 SHALL 在沙箱可用時，讓新建立的 agent 預設使用沙箱。關閉沙箱 MUST 由擁有者在 console 確認，MUST NOT 能從 LINE 或由 agent 更改。

#### Scenario: 建立 agent
- **WHEN** 擁有者在支援的平台建立 agent，沒有變更沙箱設定
- **THEN** 該 agent 使用沙箱

#### Scenario: 關閉
- **WHEN** 擁有者關閉沙箱
- **THEN** console 先說明 agent 將能讀取其他檔案，確認後才關閉

#### Scenario: 升級
- **WHEN** 已有 agent 的擁有者升級
- **THEN** 既有的 agent 仍可讀取與先前相同的檔案，並標示「沒有沙箱」與開啟方式

### Requirement: 縮小範圍時重新開始
開啟沙箱、移除共享資料夾或收回寫入時，系統 SHALL 停止該 agent 未完成的工作，並在它回覆的每個官方帳號開始新的對話。有未完成的工作時 MUST 先取得擁有者確認。放寬範圍 SHALL 從下一個工作開始生效，且 MUST NOT 中斷工作或對話。

#### Scenario: 移除資料夾
- **WHEN** agent 正在執行工作，擁有者移除它的共享資料夾並確認
- **THEN** 工作停止，下一則訊息以新的對話執行，且看不到該資料夾

#### Scenario: 沒有確認
- **WHEN** 擁有者看到停止工作的說明後取消
- **THEN** 範圍、工作與對話都不變

#### Scenario: 新增資料夾
- **WHEN** agent 正在執行工作，擁有者新增共享資料夾
- **THEN** 執行中的工作不受影響，下一則訊息延續對話並看得到該資料夾

