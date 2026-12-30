## 1. 先驗證，再實作

- [x] 1.1 macOS：以「只允許列出的路徑」執行真正的 Claude Code，確認登入、對話接續、權限請求、MCP server 與停止都正常；確認 `~/.claude.json` 能否唯讀；把結果記錄在 design.md
- [x] 1.2 macOS：確認 `launchctl`、開啟其他 App、Apple Events 與 container 的 socket 都無法繞出沙箱，每一項都有「沒有沙箱時會成功」的對照
- [x] 1.3 Linux：在 Ubuntu 以 `bwrap` 重複 1.1 與 1.2，包含 AppArmor 限制 user namespace 的情況，以及 D-Bus 與 systemd（2026-12-28 在乾淨的 Ubuntu 24.04 arm64 VM 以真實的 Claude Code 通過：登入、對話接續、權限請求、停止、`systemd-run` 無法繞出，並有沙箱外的對照。使用者自己的 MCP server 沒有測）
- [x] 1.4 Codex：在 macOS 與 Linux 驗證 permission profile 的讀取限制、核准後能否寫入工作目錄、能否停用 MCP server、是否把專案標為信任；**結果先回報給擁有者決定**，沒通過就維持「沒有沙箱」
- [ ] 1.5 依結果更新 design.md 與規格，並通過 `openspec validate --strict`

## 2. 資料

- [x] 2.1 新增 `0005` migration：`agents.sandbox` 與 `agent_folders`；測試既有的 agent 為關閉、升級途中失敗時資料不變，以及從 0.3.0 直接升級
- [x] 2.2 共享資料夾的新增、移除與寫入權限；測試重複的路徑、移除 agent 後的紀錄
- [x] 2.3 路徑檢查：解析 symlink，拒絕根目錄、家目錄與上層、資料目錄及 agent 設定目錄；在三個平台測試，包含大小寫不同的路徑與 Windows 的路徑格式

## 3. 沙箱

- [x] 3.1 新的 `sandbox` crate：與平台無關的範圍，「一定拒絕」優先於其他項目；以單元測試確認含空格、引號、括號與中文的路徑不會改變規則
- [x] 3.2 macOS 的 `sandbox-exec`；在 macOS CI 以真正的 process 測試允許、唯讀、拒絕、symlink、hard link、子程序與 1.2 的繞出途徑
- [x] 3.3 Linux 的 `bwrap`；在 Ubuntu CI 進行相同的測試，並測試沒有安裝時的結果
- [x] 3.4 Windows 回報不支援；在 Windows CI 確認 agent 仍以原本的方式執行
- [x] 3.5 實際測試沙箱的方法；測試規則失效時回報失敗，而不是通過
- [x] 3.6 在 macOS 與 Linux 測試停止與逾時仍會結束沙箱內的所有 process

## 4. Agent

- [x] 4.1 `RunRequest` 帶入範圍；沙箱無法建立或資料夾已改變時回傳明確的錯誤，測試 agent 從未啟動
- [x] 4.2 Claude Code 以沙箱執行，加上 `--add-dir` 與第二層的設定，並關閉它自己的沙箱；以模擬的 CLI 在三個平台測試參數，沒有沙箱的 agent 參數不變
- [x] 4.3 其他工作目錄的對話紀錄與會在沙箱外生效的設定受到保護；以真正的檔案在 macOS 與 Linux 測試
- [x] 4.4 Codex 依 1.4 的決定實作：使用 permission profile，或固定標示「沒有沙箱」；測試使用者的設定不能放寬

## 5. 執行與更改

- [x] 5.1 縮小範圍時停止工作並開始新的對話；測試 agent 回覆兩個官方帳號、沒有確認，以及更改途中失敗時不會以舊的範圍執行
- [x] 5.2 放寬範圍從下一個工作生效；測試執行中的工作與對話不中斷
- [x] 5.3 更改沙箱或共享資料夾時結束一小時的允許，yolo 模式不變；測試自動允許時仍在沙箱內，以及 yolo 模式開啟時關閉沙箱的說明
- [x] 5.4 在 LINE 說明沙箱無法使用與開始新對話的原因；測試訊息不含其他資料夾的內容

## 6. 主控台與文件

- [x] 6.1 Agent 頁面的沙箱開關與共享資料夾，錯誤顯示在該欄位旁；測試沒有 JavaScript 時也能使用
- [x] 6.2 Agent 清單與狀態頁標示「沒有沙箱」與原因；測試支援、不支援、缺少 bubblewrap 與既有 agent 的顯示
- [x] 6.3 引導設定建立的第一個 agent 預設使用沙箱；測試不支援的平台仍可完成設定
- [x] 6.4 更新 `docs/security.md`、`docs/install.md` 與 `CHANGELOG.md`，寫明不限制網路、自動允許與 yolo 模式不會放寬沙箱、共用平台設定、Keychain 與檔名可能看得到

## 7. 驗證

封存時尚未完成的項目保持未勾選：

- 真正的 Claude Code 在 Linux 沙箱中的登入與執行（1.3、1.5、7.3），在發佈正式版前完成
- 7.4 在 MVP 後與其他 Windows 測試一起進行

- [x] 7.1 三個平台的 CI 全部通過，並產生簽章版
- [x] 7.2 以簽章版在 macOS 實測：兩個官方帳號各用一個 agent，互相讀取失敗、共享資料夾可讀、開放寫入後可寫（2026-12-28 通過，一個帳號用 Claude Code，另一個用 Codex）
- [ ] 7.3 在真實的 Linux 電腦重複 7.2（2026-12-28 在 VM 以一個官方帳號通過：看不到其他資料夾、共享資料夾預設唯讀、開放寫入後可寫；兩個帳號沒有測）
- [x] 7.4 Windows 實機確認標示「沒有沙箱」且可正常使用；與其他 Windows 測試一起在 MVP 後進行（2026-12-30 在 Windows 11 Arm64 VM（以模擬方式執行 x64 版，UAC 開啟，Claude Code 2.1.358）通過）
