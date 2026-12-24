# environment-check Specification

## Purpose
定義首次設定時如何依序檢查這台電腦需要的東西、有問題時停在哪一項，以及哪些項目可以先略過、哪些通過之前不能繼續。

## Requirements
### Requirement: 逐項檢查
環境檢查 SHALL 依序進行，一次只顯示目前這一項與已完成的項目，MUST NOT 先列出尚未進行的項目。

#### Scenario: 一切正常
- **WHEN** 每一項都通過
- **THEN** 不需要操作就依序進行到最後，並可以繼續設定

#### Scenario: 必要項目有問題
- **WHEN** 安裝位置、agent 安裝或登入沒有通過
- **THEN** 停在那一項並說明處理方式，通過之前不能繼續

#### Scenario: 其他項目有問題
- **WHEN** 金鑰儲存區、LINE 連線或連接埠沒有通過
- **THEN** 停在那一項，使用者可以重新檢查或先略過
