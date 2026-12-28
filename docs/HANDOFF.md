# FastNotes 交接

**接力棒：** 進行中（Claude，2026-12-27 起）。工作分支：claude/project-thread-rg87sw（草稿 PR 1）；目前的修改在 `claude/project-thread-g9lrw8`（已含 `claude/project-thread-f169yd`），審查完一起併回。

這裡只寫現況；各功能的位置與做法、歷次審查的逐項處理在 [history.md](history.md)，用 grep 查，不要整份讀。

## 接手第一件事：併回工作分支

1. 錯誤日誌 PR 2 已合進工作分支（62e482c），也已併入 `claude/project-thread-g9lrw8`，並為審查修正新增的失敗補了日誌。
2. 917add7 的審查意見與八輪複審（ddc3aff、128d320、2bd165c、4bcef3f、34f9445、5d472b9、6f17e83、412389a）的意見都已處理。順序：這個分支先跑完 Windows 檢查並凍結，從 62e482c 起的差異整批送 ai-review，有收據後才併回工作分支；一輪的意見一次修完再送。
   - 還沒有 PR 的分支這樣跑全部檢查（同 `check-release`）：`gh api -X POST repos/<擁有者>/fast-notes/actions/workflows/ci.yml/dispatches -f ref=<分支>`。
3. 新增失敗時：在說明錯誤的地方用 `desk::note("階段", kind)` 記一次，不寫內容、檔名、路徑。`Io` 已由 vault 的 `disk_failed` 或 `place::failed` 記過。當機由 `win/crash.rs` 處理，不可呼叫 `fast_log::catch_crashes`。

## 現況

完成並接上畫面：筆記與格式編輯、搜尋、今天頁、團隊頁（計畫、專案、週報、月報、年終）、匯入與匯出、附件、舊版本與永久刪除、每日備份與整個還原、同事共用、更改主密碼、短密碼、鎖定時先記一筆、閒置時整理。

- 規則：`format.md`（加密）、`team.md` 與 `team-format.md`（同步）、`work.md`、`note-syntax.md`、`exports.md`。入口：`crates/app/src/desk.rs`（不含畫面）、`win/frame.rs`、`win/frame/`。
- ad578e8：Windows 檢查全部通過（含 `crash`），圖看過。
- 審查修正都在 `claude/project-thread-g9lrw8`。24427f9：Linux 全部測試（項數見最新一次 `ci`）、兩個目標的 clippy、不含測試功能的 clippy、加長隨機測試（每項 10,000 輪）與 Wine 主視窗 33 項都通過；之後只改這份文件。Windows 檢查以這個分支最新一次手動執行的 `ci` 為準（前一次 412389a 全部通過）。Windows 全部檢查超過 20 分鐘，所以時限是 40 分鐘。
- Wine 的 `window` 測試有 5 項失敗，因為 Wine 沒有文字點選定位；真的 Windows 上都通過。
- 貼 `check` 只跑測試；測試版程式要貼 `check-release` 才會產生。

## 審查

| 範圍 | 狀態 |
|---|---|
| 8ce5b08 以前的全部程式 | Fable 審過並複查，意見已修 |
| core（73f8927） | 外部審查由 Claude 審完，意見已修 |
| 917add7 的全部程式（不含測試檔、圖片、docx 範本） | ai-review 審完 20 份，沒有通過；意見已處理，待複審 |
| 62e482c 到 412389a 的修正 | ai-review 審了八輪（12、14、15，之後每輪 16 份），沒有通過；後五輪只剩低風險，意見已修，和之後的修正一起待複審 |
| 其他範圍 | 見 history.md「審查狀態」 |

## 下一步（併回之後）

1. 917add7 的意見裡刻意不改的小項與理由在私人專案檔案，其他人請向使用者索取。
2. 接 `fast-protocol`（fast-common 的 `protocol/SPEC.md`）；接好前不要列進 `--capabilities`，細節在 history.md「其他」。
3. 從損壞檔案救援；假磁碟測試（`storage-tests.md` 第 2 節）；偵測網路磁碟與同步資料夾。
4. 真機測試：強制關機、共用資料夾、鎖定與睡眠、拖放、Word 與 Excel 開啟匯出檔；注音組字到一半就用滑鼠按「記下」、或在「新增工作」按 Ctrl+1／2。
5. 內文圖片、PDF 與圖片文字：等隔離讀取程式在目標電腦的結果。
6. 正式版前處理 `--measure`、`--png`、`--trial`，並確認檢查的 `supply-chain` 通過（`deny.toml` 有一項附理由的例外）。完整 1.0 並經 ai-review 完整審查通過，才請使用者測試。

## 還沒做

- 沒有任何人有的附件，警告沒有「不再等」；讀不出共同祖先時每次同步都重算。
- 備份時有附件讀不出來的提示，鎖定再解鎖後不會再出現（沒有存下這個狀態）；缺團隊空間的提示會。
- 標籤名稱兩人同時改沒有選擇畫面；共用資料夾的舊空間、`before-restore-…` 不自動清；團隊庫的附件不回收。
- 標題下的警告和解鎖頁的說明在最小視窗、三類都滿三項時仍可能放不下。
- 本機剛中止的備份還沒放開鎖時，會顯示「另一台電腦正在備份」，十分鐘後自動再試；檔案伺服器的鎖行為沒有實測。
- 整理、匯出、匯入的解析、加入大附件在視窗執行緒執行，大庫的停頓沒量過。

- 沒有代號的新工作通知無法標為已讀；過去期間的報告用目前的狀態算。
- 報告修改的沿用（`report/changes.rs`）、通知、本週改期、會議系列等查詢還沒接上畫面。
- 只有自己一人、最新那份備份清單認證失敗時，畫面說有缺損，要自己選較早一份。

## 注意

- 逐一中斷磁碟動作的長測試平常只抽一部分，`FASTNOTES_ROUNDS` 才全跑。
- Wine 畫不出含工作或連結的本文，輸入框中文是方塊；以 Windows 檢查的圖為準。
