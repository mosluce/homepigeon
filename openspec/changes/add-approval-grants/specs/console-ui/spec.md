## MODIFIED Requirements

### Requirement: 設定的分組與總覽
設定頁 SHALL 將設定分為「一般」（公開網址、自動啟動）、「Agents」（各 agent 的平台、工作目錄、回覆的官方帳號，以及 yolo 模式是否開啟）、「平台」（Claude Code 與 Codex 的安裝與登入）與「LINE」（回覆的 agent、憑證、webhook、配對、圖文選單、主動通知、移除）。只有一個官方帳號時，它的設定 MUST 直接列在設定頁；有多個時，設定頁 SHALL 列出每個帳號的狀態，並連到各自的頁面，以相同的方式列出設定。每一項 MUST 在展開前就顯示名稱與目前的值或狀態。

#### Scenario: 開啟設定頁
- **WHEN** 擁有者直接開啟設定頁
- **THEN** 所有項目依上述順序列出，且沒有展開任何表單

#### Scenario: 沒有使用的平台
- **WHEN** 只使用過 Claude Code
- **THEN** Codex 標示為未使用並提供加入的操作，且不宣稱它是否已登入

#### Scenario: 多個官方帳號
- **WHEN** 有兩個官方帳號，擁有者開啟設定頁
- **THEN** 頁面列出兩個帳號、各自回覆的 agent 與狀態，不顯示任何一個帳號的表單

#### Scenario: 前往特定項目
- **WHEN** 擁有者從狀態頁前往某一項設定
- **THEN** 設定頁展開該項並捲動到它

#### Scenario: yolo 模式
- **WHEN** 擁有者第一次查看 agent 的頁面
- **THEN** yolo 模式以未勾選的核取方塊顯示，並說明開啟後不再詢問與它的風險
