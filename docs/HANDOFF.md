# FastNotes 交接

**接力棒：** 進行中（Claude，2026-12-27 18:50 台灣時間起）。工作分支：claude/project-thread-rg87sw（草稿 PR 1）；目前的修改在 `claude/project-thread-f169yd`，從交接分支接續，等 PR 2 合併後一起併回。

這份在交接分支 `claude/notes-handoff`，比工作分支多三個提交，還沒併回。這裡只寫現況；各功能的位置與做法、歷次審查的逐項處理在 [history.md](history.md)，用 grep 查，不要整份讀。

## 接手第一件事：併回工作分支

1. 錯誤日誌 PR 2（目標是工作分支）由日誌討論串合併。看 `gh api repos/cct08311github/fast-notes/pulls/2 --jq '[.state,.merged,.head.sha]'`。
2. 合併後：切到工作分支、`git merge --no-edit origin/claude/notes-handoff`。預期會衝突的檔：`crates/app/src/win/frame.rs`、`win/frame/work.rs`、`place.rs`、`crates/note/src/library.rs`。兩邊的行為都要保留。
3. 為下列失敗補日誌（在處理錯誤的地方記，不寫內容、檔名、路徑）：`Desk::tidy_up`、`Desk::wipe`、更改主密碼的 `Unsure`／`Changed` 失敗、短密碼設定失敗、備份、同步、`App::jot`、`collect_jots`、`header::catch_up`。
4. 跑 AGENTS.md 的全部測試與 Wine，把「合併差異＋d227ed2」一次送 Fable，修完才推工作分支並貼 `check`。合併與發布前依審查關卡要有審查收據。

## 現況

完成並接上畫面：筆記與格式編輯、搜尋、今天頁、團隊頁（計畫、專案、週報、月報、年終）、匯入與匯出、附件、舊版本與永久刪除、每日備份與整個還原、同事共用、更改主密碼、短密碼、鎖定時先記一筆、閒置時整理。

- 規則：`format.md`（加密）、`team.md` 與 `team-format.md`（同步）、`work.md`、`note-syntax.md`、`exports.md`。入口：`crates/app/src/desk.rs`（不含畫面）、`win/frame.rs`、`win/frame/`。
- ad578e8：Windows 檢查全部通過（含 `crash`），圖看過。
- d227ed2（鎖定記事的強健性、改密碼中斷的提示、輸入法）：兩個目標的 clippy、vault、note、app、team 測試與 Wine 主視窗 8 項通過。**未在 Windows 驗證。**

## 審查

| 範圍 | 狀態 |
|---|---|
| 同步引擎、整理、更改密碼、短密碼、鎖定時先記一筆（到 6691d4c） | Fable 審過，意見已修並複查 |
| 6691d4c 到 d227ed2 | 待 Fable，和日誌合併差異一起送 |
| `vaults.rs`、`team.rs`、`backup.rs`、`choice.rs`、`share.rs` 與 `share/`、`import/markdown.rs`、`json.rs`、`shown.rs`、匯出附件 | 待 Fable |
| 其他範圍 | 見 history.md「審查狀態」 |
| 全部程式與文件 | 待 Gemini |

## 下一步（併回之後）

1. 送審上表未審的部分。
2. 接 `fast-protocol`（fast-common 的 `protocol/SPEC.md`）；接好前不要列進 `--capabilities`，細節在 history.md「其他」。
3. 從損壞檔案救援；假磁碟測試（`storage-tests.md` 第 2 節）；偵測網路磁碟與同步資料夾。
4. 真機測試：強制關機、共用資料夾、鎖定與睡眠、拖放、Word 與 Excel 開啟匯出檔；注音組字到一半就用滑鼠按「記下」、或在「新增工作」按 Ctrl+1／2。
5. 內文圖片、PDF 與圖片文字：等隔離讀取程式在目標電腦的結果。
6. 正式版前處理 `--measure`、`--png`、`--trial`，重跑 `cargo deny`。完整 1.0 並經雙方審完，才請使用者測試。

## 還沒做

- 沒有任何人有的附件，警告沒有「不再等」；讀不出共同祖先時每次同步都重算。
- 標籤名稱兩人同時改沒有選擇畫面；共用資料夾的舊空間、`before-restore-…` 不自動清；團隊庫的附件不回收。
- 標題下的警告只有一行，多種問題同時出現時後面會被裁掉。
- 整理、匯出、加入大附件在視窗執行緒執行，大庫的停頓沒量過。

## 注意

- 逐一中斷磁碟動作的長測試平常只抽一部分，`FASTNOTES_ROUNDS` 才全跑。
- Wine 畫不出含工作或連結的本文，輸入框中文是方塊；以 Windows 檢查的圖為準。
