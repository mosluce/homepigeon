## Why

`v0.1.0` 要解壓縮、放到固定位置，再用兩個終端機執行 `run` 與 `open`。目標使用者不該需要終端機：安裝後開啟，就能在選單列看到 homepigeon，並從那裡完成所有操作。

## What Changes

- 新增桌面程式 `homepigeon-app`：在 macOS 選單列或 Windows 通知區域顯示圖示，啟動並看管 broker，提供開啟主控台、重新啟動、開啟 log 與結束
- 第一次啟動時自動開啟主控台並檢查環境，通過後才開始設定
- macOS 以 `.dmg`、Windows 以安裝程式發佈，取代原本的壓縮檔
- 自動啟動改為啟動桌面程式（有安裝桌面程式時）
- 主控台與文件不再要求使用者開啟終端機

## Capabilities

### New Capabilities
- `desktop-app`: 常駐圖示、broker 的啟動與看管
- `environment-check`: 第一次啟動時的環境檢查
- `app-installer`: macOS 與 Windows 的安裝、升級與移除

### Modified Capabilities

（`add-line-claude-mvp` 尚未封存，沒有既有的 spec 可修改；其中的需求仍然成立）

## 不在範圍內

- Linux 的常駐圖示與安裝檔：GNOME 預設不顯示常駐圖示，且主要用途是沒有桌面的主機。Linux 維持單一執行檔與 CLI
- 程式碼簽章與公證：需要 Developer ID 與 Windows 憑證
- 自動更新
- 原生設定視窗：設定仍在瀏覽器的主控台
- 代為安裝 Claude Code

## Impact

- 新增相依：`tao`、`tray-icon`（只用於 macOS 與 Windows）、`png`、`winresource`（只在建置 Windows 版時使用）
- CLI 保留，供 Linux、測試與進階使用
- 版本升為 `0.2.0`，資料格式不變
