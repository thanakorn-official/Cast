# CastNoah ขั้นที่ 3: การแตะ: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** แตะจออุปกรณ์แล้วคอมตอบสนองตรงจุดที่แตะ ทั้งแบบแสดงซ้ำและจอเสริม

**Architecture:** แอปส่งนิ้วทั้งหมดที่แตะอยู่ทุกครั้งที่มีการเปลี่ยนแปลง คอมเทียบกับครั้งก่อนแล้วสั่ง Windows เป็นการสัมผัสแท้ (`InjectSyntheticPointerInput`) ในเธรดของตัวเอง เพื่อไม่ให้รอการเข้ารหัสภาพ

**Tech Stack:** เหมือนขั้นที่ 2

**Spec:** `docs/superpowers/specs/2026-12-23-castnoah-design.md`

## Global Constraints

- เขียนด้วย Rust ทั้งสองฝั่ง; ข้อความที่ผู้ใช้เห็นเป็นภาษาไทย; ข้อมูลวิ่งผ่านสาย USB เท่านั้น; ใช้ทีละเครื่อง
- โปรแกรมปกติไม่ใช้สิทธิ์ผู้ดูแล
- test ที่ไม่ใช่ `#[ignore]` ห้ามส่งการแตะเข้า Windows จริง; test จริงแตะได้เฉพาะหน้าต่างของตัวเอง ตรวจด้วย `WindowFromPoint` ก่อนทุกครั้ง และคืนตำแหน่งเมาส์
- เกณฑ์ความเร็วเดิม: เฉลี่ยไม่ต่ำกว่า 55 fps, p95 ไม่เกิน 80 ms, p50 เพิ่มไม่เกิน 10 ms

## Review Focus

1. ดึงสาย หมุนจอ หรือกดโฮมขณะนิ้วแตะอยู่: การแตะถูกยกเลิก ไม่เกิดคลิก และไม่ค้าง (Task 2)
2. การเข้ารหัสหรือการปรับจอช้าเกิน 0.5 วินาทีขณะนิ้วแตะอยู่: ไม่กลายเป็นคลิก (Task 2)
3. แตะในแถบดำ: ไม่มีอะไรเกิดขึ้น; ลากจากในภาพออกไปแถบดำ: ค้างที่ขอบ (Task 2)
4. Windows ไม่รับการแตะ (หน้าล็อก หรือหน้าขอสิทธิ์): ภาพยังแสดงต่อ และแตะได้อีกเมื่อกลับมาปกติ (Task 2)
5. ผู้ใช้ย้ายตำแหน่งจอเสริมใน Settings ระหว่างแสดง: แตะยังตรง (Task 2)

---

### Task 1: ข้อความ `Touch` และฝั่ง Android

**Files:** Modify `crates/proto/src/lib.rs`, `crates/proto/src/viewer.rs`, `crates/android/src/lib.rs`

**Interfaces: Produces**

```rust
pub const VERSION: u16 = 2;
pub const MAX_FINGERS: usize = 10;
/// ตำแหน่งเป็นส่วนใน 65536 ของความกว้างและความสูงหน้าต่าง จากมุมซ้ายบน
pub struct Finger { pub id: u8, pub x: u16, pub y: u16 }
/// ชนิด 10: `cancelled` 1 ไบต์ ตามด้วยนิ้วละ 5 ไบต์ นิ้วทั้งหมดที่ยังแตะอยู่
Message::Touch { cancelled: bool, fingers: Vec<Finger> }
impl Viewer { pub fn touched(&mut self, fingers: impl IntoIterator<Item = (i32, f32, f32)>, cancelled: bool); }
```

- [ ] **Step 1: เขียน test** `lib.rs`: เพิ่ม `Touch` ใน `every_variant`; เกิน 10 นิ้วหรือความยาวไม่ลงตัวได้ `InvalidData`. `viewer.rs`: `touches_are_parts_of_the_window` (มุม, กลาง, นอกหน้าต่างถูกตัดเข้าขอบ), `without_a_window_nothing_is_touched`, `only_the_last_of_several_moves_is_sent` (นิ้วชุดเดิมรวมเป็นข้อความเดียว แต่การแตะลงและยกขึ้นไม่หาย)
- [ ] **Step 2:** `cargo test -p castnoah-proto` ต้องไม่ผ่าน แล้วเขียนให้ผ่าน
- [ ] **Step 3:** Android: `Down`, `PointerDown`, `Move` ส่งทุกนิ้ว; `PointerUp` เว้นนิ้วที่ยก; `Up` ว่าง; `Cancel` ว่างและ `cancelled`; ปุ่มย้อนกลับเหมือนเดิม
- [ ] **Step 4:** Commit `feat: send touches from the device`

### Task 2: ส่งการแตะเข้า Windows

**Files:** Create `crates/host/src/touch.rs`, `crates/host/tests/touch.rs`; Modify `session.rs`, `screen.rs`, `capture.rs`

**Interfaces**
- Consumes: `Message::Touch`, `letterbox`
- Produces: `FrameSource::monitor(&self) -> Option<isize>` (ค่าเริ่มต้น `None` คือแตะไม่ได้); `touch::Target { monitor: isize, picture: (u32, u32) }`; `touch::run(commands: Receiver<Command>, target: &Mutex<Option<Target>>)`

- เธรดรับข้อมูลส่ง `Touch` ให้เธรดการแตะโดยตรง และสั่งยกเลิกเมื่อได้ `Resize`, `Pause` หรือการเชื่อมต่อจบ
- ระหว่าง `configure` ไม่มี `Target`; ตำแหน่งจออ่านใหม่จาก Windows ทุกครั้งที่ใช้
- นิ้วที่ถูกยกเลิก หรือเริ่มแตะในแถบดำ ไม่มีผลจนกว่าจะยกแล้วแตะใหม่
- ส่งตำแหน่งเดิมซ้ำทุก 100 ms ขณะมีนิ้วแตะ

- [ ] **Step 1: เขียน test** ของการแปลงตำแหน่ง (แถบดำ, จอที่ตำแหน่งติดลบ) และของลำดับนิ้ว ตาม Review Focus 1 ถึง 3; `session.rs`: `touches_do_not_disturb_the_stream`
- [ ] **Step 2: เขียน test `#[ignore]`** `touches_reach_a_window_on_the_extended_display`: แตะ, กดค้าง 1 วินาทีได้คลิกขวา, ปลายทางหายขณะแตะแล้วไม่เกิดคลิก
- [ ] **Step 3:** รันแล้วต้องไม่ผ่าน เขียนโค้ด แล้วรันจนผ่าน
- [ ] **Step 4:** Commit `feat: pass touches on to Windows`

### Task 3: ตรวจกับเครื่องจริงและเอกสาร

- [ ] **Step 1:** `cargo xtask dist` แล้วแตะด้วย `adb shell input` ลงหน้าต่างทดสอบ: มุมและกลางจอ คลาดไม่เกิน 2 พิกเซล
- [ ] **Step 2:** วัดความเร็วระหว่างลากนิ้วต่อเนื่อง ตามเกณฑ์ใน Global Constraints
- [ ] **Step 3:** README: วิธีแตะ และจุดที่แตะไม่ได้
- [ ] **Step 4:** Commit `docs: describe touch`
