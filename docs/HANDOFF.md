# FastNotes 交接

**接力棒：** 進行中（Claude，2026-12-27 18:50 台灣時間起）。工作分支：claude/project-thread-rg87sw（草稿 PR 1）；目前的修改在 `claude/project-thread-f169yd`，從交接分支接續，等 PR 2 合併後一起併回。

這裡只寫現況；各功能的位置與做法、歷次審查的逐項處理在 [history.md](history.md)，用 grep 查，不要整份讀。

## 接手第一件事：併回工作分支

1. 錯誤日誌 PR 2（目標是工作分支）由日誌討論串合併。看 `gh api repos/cct08311github/fast-notes/pulls/2 --jq '[.state,.merged,.head.sha]'`。
2. 合併後：切到工作分支、`git merge --no-edit origin/claude/project-thread-f169yd`（已包含交接分支）。預期會衝突的檔：`crates/app/src/win/frame.rs`、`win/frame/work.rs`、`place.rs`、`crates/note/src/library.rs`。兩邊的行為都要保留。
3. 為下列失敗補日誌（在處理錯誤的地方記，不寫內容、檔名、路徑）：`Desk::tidy_up`、`Desk::wipe`、更改主密碼的 `Unsure`／`Changed` 失敗、短密碼設定失敗、備份、同步、`App::jot`、`collect_jots`、`header::catch_up`。
4. 跑 AGENTS.md 的全部測試與 Wine，把合併差異送 Fable，修完才推工作分支並貼 `check`。合併與發布前依審查關卡要有審查收據。

## 現況

完成並接上畫面：筆記與格式編輯、搜尋、今天頁、團隊頁（計畫、專案、週報、月報、年終）、匯入與匯出、附件、舊版本與永久刪除、每日備份與整個還原、同事共用、更改主密碼、短密碼、鎖定時先記一筆、閒置時整理。

- 規則：`format.md`（加密）、`team.md` 與 `team-format.md`（同步）、`work.md`、`note-syntax.md`、`exports.md`。入口：`crates/app/src/desk.rs`（不含畫面）、`win/frame.rs`、`win/frame/`。
- ad578e8：Windows 檢查全部通過（含 `crash`），圖看過。
- 2026-12-27 的八批審查修正（備份還原、開庫、共用附件、匯入匯出、作證清單、編輯、工作管理、跳脫）已在 `claude/project-thread-f169yd`；全部測試、兩個目標的 clippy 與 Wine 主視窗 13 項通過。**未在 Windows 驗證。**

## 審查

| 範圍 | 狀態 |
|---|---|
| 73f8927 以前的全部程式 | Fable 審過（含 6691d4c 到 d227ed2），意見已修 |
| 73f8927 到 9299f0d 的修正 | Fable 複查過，意見已修 |
| 9299f0d 之後的修正 | 待 Fable 複查 |
| core 的 syntax、edit、work（73f8927） | 外部審查由 Claude 審完，意見已修；不算 Gemini |
| core 其餘、note、vault、team、app | 待外部審查 |
| 其他範圍 | 見 history.md「審查狀態」 |
| 全部程式與文件 | 待 Gemini |

## 下一步（併回之後）

1. 等上表的複查與 Gemini 的結果，屬實的修正後再複查。
2. 接 `fast-protocol`（fast-common 的 `protocol/SPEC.md`）；接好前不要列進 `--capabilities`，細節在 history.md「其他」。
3. 從損壞檔案救援；假磁碟測試（`storage-tests.md` 第 2 節）；偵測網路磁碟與同步資料夾。
4. 真機測試：強制關機、共用資料夾、鎖定與睡眠、拖放、Word 與 Excel 開啟匯出檔；注音組字到一半就用滑鼠按「記下」、或在「新增工作」按 Ctrl+1／2。
5. 內文圖片、PDF 與圖片文字：等隔離讀取程式在目標電腦的結果。
6. 正式版前處理 `--measure`、`--png`、`--trial`，重跑 `cargo deny`。完整 1.0 並經雙方審完，才請使用者測試。

## 還沒做

- 沒有任何人有的附件，警告沒有「不再等」；讀不出共同祖先時每次同步都重算。
- 標籤名稱兩人同時改沒有選擇畫面；共用資料夾的舊空間、`before-restore-…` 不自動清；團隊庫的附件不回收。
- 標題下的警告只有一行，多種問題同時出現時後面會被裁掉。
- 本機剛中止的備份還沒放開鎖時，會顯示「另一台電腦正在備份」，十分鐘後自動再試；檔案伺服器的鎖行為沒有實測。
- 整理、匯出、匯入的解析、加入大附件在視窗執行緒執行，大庫的停頓沒量過。

- 沒有代號的新工作通知無法標為已讀；過去期間的報告用目前的狀態算。
- 報告修改的沿用（`report/changes.rs`）、通知、本週改期、會議系列等查詢還沒接上畫面。
- 只有自己一人、最新那份備份清單認證失敗時，畫面說有缺損，要自己選較早一份。

## 注意

- 逐一中斷磁碟動作的長測試平常只抽一部分，`FASTNOTES_ROUNDS` 才全跑。
- Wine 畫不出含工作或連結的本文，輸入框中文是方塊；以 Windows 檢查的圖為準。
