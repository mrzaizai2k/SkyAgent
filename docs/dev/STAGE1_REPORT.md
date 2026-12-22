# SkyAgent Stage 1

## Thay đổi

- App dùng các crate trong `engine/clients`. Khi mở, app dùng Dexter đang nghe ở cổng 8766 hoặc tự chạy Dexter, rồi khởi động brain trong WSL. App kiểm tra owner token qua HMAC trước khi báo Ready. Các task dùng chung brain và Codex app-server. Bộ giám sát thử khởi động lại tối đa ba lần và báo lỗi trên giao diện. Khi thoát, app dừng các tiến trình do chính app tạo.
- Brain gọi `provider.warm()` và chạy một bước Dexter với ảnh JPEG tạo trong bộ nhớ trước khi mở cổng nhận task.
- Sau khi có consent nếu dùng Drive, cửa sổ thu thành thanh **Working · Stop** ở góc trên bên phải và khôi phục khi task kết thúc. Cửa sổ chính và hộp thoại consent đặt `WDA_EXCLUDEFROMCAPTURE`. Windows kiểm tra PID của cửa sổ và các cửa sổ cha ngay trước khi gửi input chuột. Đường nhả phím và nút đang giữ vẫn hoạt động khi bị chặn.
- Chạy lại `powershell -NoProfile -File app/install-brain.ps1` sau khi sửa engine. Script dựng và cài package từ bản sao trong WSL vào `brain-venv`. Có thể đặt `distro`, `wsl_root`, `codex_bin` và `dexter_command` (mảng argv) trong `%LOCALAPPDATA%\SkyAgent\config.json`. Mặc định dùng distro của WSL, thư mục `$HOME/code_bao/SkyAgent`, tự tìm Codex và dùng Dexter đã cài trong thư mục SkyAgent của WSL. WebView2 lưu dữ liệu trong thư mục SkyAgent ở LocalAppData.

## Kiểm thử và số đo

| Kiểm tra | Kết quả |
| --- | --- |
| `cargo test -p freefall-client-core -p freefall-windows` | 194 đạt |
| `cargo test` cho app | 2 đạt. Benchmark opt-in chạy riêng và đạt |
| Pytest cho pointer, server và session | 91 đạt |
| Build app | Đạt với `CARGO_TARGET_DIR=C:\code\SkyAgent\build` |
| Từ mở app đến Ready | 5,759 s, đo bằng Windows UI Automation, Dexter đã chạy |
| Dry-run `open Settings`, lần 1 và lần 2 | 0,085 s và 0,074 s, cùng một brain đã làm ấm, ảnh fixture và backend giả |
| Phục hồi sau khi dừng brain do app mở | 5,093 s đến Ready với PID brain mới |
| Thoát app | Brain do app mở đã dừng. Dexter có sẵn giữ nguyên PID |

Hai lượt dry-run xác nhận backend không phát input. Chưa chạy Drive thật, chưa kiểm tra thanh đang làm việc bằng ảnh chụp màn hình thật, và chưa đo lần khởi động mà app phải tự mở Dexter từ cổng trống.
