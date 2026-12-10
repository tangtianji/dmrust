## 复杂场景对比结果

环境：DM8 @ 内网测试环境；每驱动 3 轮，轮间 10s，驱动间 30s；数据形状三驱动一致（20k 行基础表 / 2k 行宽表 / 4×5k 并发）。

| 场景 | dmrust | dmpython | dmpure | 最优 |
|---|---:|---:|---:|:--:|
| join | 507,073 | 406,800 | 564,542 | dmpure |
| aggregate | 2,339,611 | 2,304,172 | 2,105,679 | dmrust |
| subquery | 1,526,887 | 1,466,185 | 1,316,026 | dmrust |
| pagination | 13,525 | 13,264 | 12,957 | dmrust |
| txn_mixed | 14,599 | 14,535 | 12,633 | dmrust |
| types_write | 50,860 | 41,767 | 55,182 | dmpure |
| types_read | 198,018 | 141,626 | 186,771 | dmrust |
| bulk_load | 66,488 | 50,020 | 86,332 | dmpure |
| bulk_read | 236,980 | 176,453 | 328,808 | dmpure |
| pool_concurrent | 114,796 | 65,359 | 109,260 | dmrust |

### 每轮明细（rows/s）

| 场景 | 驱动 | r1 | r2 | r3 |
|---|---|---:|---:|---:|
| join | dmrust | 496,388 | 519,760 | 505,070 |
| join | dmpython | 390,671 | 427,789 | 401,940 |
| join | dmpure | 620,825 | 618,604 | 454,196 |
| aggregate | dmrust | 2,382,853 | 2,362,804 | 2,273,177 |
| aggregate | dmpython | 2,324,809 | 2,220,383 | 2,367,323 |
| aggregate | dmpure | 2,468,149 | 2,016,228 | 1,832,661 |
| subquery | dmrust | 1,489,153 | 1,648,480 | 1,443,028 |
| subquery | dmpython | 1,399,945 | 1,395,682 | 1,602,929 |
| subquery | dmpure | 1,481,731 | 1,378,407 | 1,087,941 |
| pagination | dmrust | 14,286 | 13,580 | 12,709 |
| pagination | dmpython | 12,401 | 13,093 | 14,297 |
| pagination | dmpure | 12,028 | 13,976 | 12,867 |
| txn_mixed | dmrust | 15,113 | 15,076 | 13,609 |
| txn_mixed | dmpython | 15,214 | 14,193 | 14,198 |
| txn_mixed | dmpure | 11,823 | 14,059 | 12,016 |
| types_write | dmrust | 53,154 | 51,222 | 48,205 |
| types_write | dmpython | 41,875 | 42,238 | 41,189 |
| types_write | dmpure | 57,144 | 56,415 | 51,986 |
| types_read | dmrust | 206,338 | 201,514 | 186,201 |
| types_read | dmpython | 142,933 | 138,930 | 143,016 |
| types_read | dmpure | 179,379 | 191,977 | 188,957 |
| bulk_load | dmrust | 67,532 | 66,686 | 65,246 |
| bulk_load | dmpython | 51,183 | 51,088 | 47,788 |
| bulk_load | dmpure | 86,326 | 90,297 | 82,372 |
| bulk_read | dmrust | 242,462 | 234,157 | 234,322 |
| bulk_read | dmpython | 171,837 | 178,530 | 178,991 |
| bulk_read | dmpure | 302,596 | 337,648 | 346,181 |
| pool_concurrent | dmrust | 110,214 | 117,472 | 116,701 |
| pool_concurrent | dmpython | 77,355 | 74,381 | 44,342 |
| pool_concurrent | dmpure | 124,188 | 113,072 | 90,519 |
