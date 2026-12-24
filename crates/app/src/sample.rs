//! An invented note that shows every kind of line.

use fastnotes_core::id::Id;

use crate::paragraph::Names;

const PERSON: &str = "000000000000000000000000000000a1";
const OTHER: &str = "000000000000000000000000000000a2";
const NOTE: &str = "000000000000000000000000000000b1";
const TAG: &str = "000000000000000000000000000000c1";
const PROJECT: &str = "000000000000000000000000000000d1";

/// The names the sample refers to.
pub fn names() -> Names {
    [
        (PERSON, "王小明"),
        (OTHER, "李雷"),
        (NOTE, "展示流程草稿"),
        (TAG, "範例"),
        (PROJECT, "樣品專案"),
    ]
    .into_iter()
    .filter_map(|(id, name)| Some((Id::parse(id)?, name.to_string())))
    .collect()
}

/// The text of the sample.
pub fn text() -> String {
    format!(
        "# 週會筆記 Weekly notes 📝
## 繁體中文與简体中文
### 第三層標題
#### Heading four
##### 第五層
###### 第六層
這是一段**粗體**、*斜體*、~~刪除線~~和`inline code`混排的文字，長到需要換行：The quick brown fox jumps over the lazy dog，然後繼續寫中文 🎉👩‍👩‍👧 直到第二行。
这是一段简体中文：我们讨论了发布时间，还需要确认说明书和测试结果。
提到 @[n:{OTHER}]，參考 [[n:{NOTE}]]，標籤 #[t:{TAG}]，附件 [說明書.pdf](a:{NOTE})。
- 第一層項目
  - 第二層項目 with English
    - 第三层项目 ✅
1. 編號一
2. 编号二
- [ ] @[n:{PERSON}] 寄出草稿 due:2026-12-31 proj:[n:{PROJECT}] ^a1
- [x] 訂會議室 done:2026-12-20
- [!decision] 改用新版範本
> 引用：先求正確，再求快。
```rust
fn main() {{
    println!(\"hello, 世界\");
}}
```
| 項目 | 负责人 | Status |
| 草稿 | 李雷 | **done** 👍 |
---
看不見的字元：abc\u{202e}def\u{200b}ghi。
"
    )
}
