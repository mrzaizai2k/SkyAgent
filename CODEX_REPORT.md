# SkyAgent • Bản Tauri tối thiểu, 22/12/2026

## Cách mở

Mở C:\code\SkyAgent\build\debug\skyagent.exe bằng tài khoản thường. Bản dev chạy trực tiếp, chưa có MSI, tray hay hotkey. Cửa sổ luôn ở trên, mặc định Dry-run. Đã kiểm tra cửa sổ mở và phản hồi ở bản trước khi bổ sung sao lưu. Bản cuối build thành công, đã chạy test Rust, chưa thử bằng thao tác trên UI.

Giữ Dexter chạy ở 8766 và để trống 8765. Mỗi phiên tự khởi chạy brain WSL trong brain-venv, dùng chatgpt:gpt-6-luna, token ngẫu nhiên 32 byte và HMAC, rồi đóng brain khi kết thúc. Brain báo dùng safety checker local. Khung hình toàn màn hình được gửi tới planner ChatGPT. Dexter là dịch vụ cục bộ. Chưa xác minh Dexter có suy luận trong Drive toàn màn hình.

## Trước khi thử Drive

**Chưa chạy Drive thật, chưa bấm Allow.** Bước đầu Dry-run cuối mất 5,039 s, vượt mốc 5 s tính từ lúc gửi tác vụ. Chưa tách riêng được độ trễ planner. Đã dừng thử nghiệm.

1. Đóng nội dung nhạy cảm, lưu công việc và đặt SkyAgent sát góc màn hình để tránh che Settings. Ghi lại loại nền và màu hoặc ảnh hiện tại để khôi phục sau thử nghiệm.
2. Nhập “change the window background to dark”, chọn Drive rồi Review. Đọc đúng tác vụ và cảnh báo điều khiển chuột, bàn phím toàn màn hình. Cancel là lựa chọn mặc định. Nếu không thấy hộp thoại đúng nội dung, dừng lại.
3. Chỉ khi chính bạn quyết định chạy, bấm Allow once đúng một lần. Mỗi phiên cần duyệt lại. Không động chuột hoặc bàn phím sau khi duyệt. Theo dõi Driving và các bước. Trước khi gửi thao tác, ứng dụng lưu WallPaper, WallpaperStyle, TileWallpaper và Background vào %LOCALAPPDATA%\SkyAgent\wallpaper-<thời điểm>.json. Nếu sao lưu thất bại ứng dụng dừng.
4. Để ngắt, dùng Stop, Esc hai lần trong một giây, hoặc lấy lại chuột/bàn phím. Khi đang chạy, đóng cửa sổ yêu cầu dừng trước. Đợi phiên kết thúc rồi đóng lại. Không buộc tắt tiến trình. Client gọi release_input khi bị dừng và khi bị hủy. Chưa kiểm chứng thao tác thật, độ trễ Stop hoặc khả năng nhả phím trên desktop thật.
5. Kiểm tra Settings → Personalization → Background rồi khôi phục nền cũ tại đó. Với màu đơn, dùng View colors và nhập RGB từ trường Background trong JSON. Với ảnh, chọn lại đường dẫn WallPaper và kiểu hiển thị cũ. Bản này lưu giá trị, không tự khôi phục hoặc sao chép ảnh.

## Kết quả

- Freefall session_fake trên backend giả đạt 25/25 trong 0,18 s. Bao gồm Esc hai lần, takeover giữa batch và khi giữ phím, nhả khi lỗi và thoát, từ chối confirmation mặc định, Dry-run không gửi input.
- Test SkyAgent kiểm tra chuyển Stop và sự kiện người dùng sang kill switch, bỏ qua sự kiện do agent đánh dấu. Đạt. Đây là kiểm tra logic, chưa đo hook Windows thực tế.
- Dry-run đầu mở Settings rồi tới Background bị dừng sau 10,72 s. Win 3,982 s, gõ Settings 0,002 s, Return 0,001 s, wait 1500 thất bại sau 4,397 s. Chưa xác định nguyên nhân. Không coi là đạt.
- Dry-run ngắn mở Settings bằng Win+I, kết thúc ngay. Lượt đầu 4,100 s và 0,004 s, tổng bộ test 6,71 s. Lượt cuối 5,039 s và 0,001 s, tổng hai bước 5,040 s, tổng bộ test 8,44 s gồm khởi động và đóng brain. Hai test SkyAgent đều đạt. Thời gian từng bước là khoảng cách giữa các kết quả phía client, gồm thời gian chờ. Không phải số đo riêng của Codex.
- Cấu hình nền sau thử nghiệm trùng bản lưu .tmp/before3.json. Không có thao tác đổi nền thật.

## Phạm vi và giới hạn

Đã dùng ClientConfig.drive_consent của Freefall sau hộp thoại Windows, không thay đổi vendor-src hoặc bỏ qua giới hạn gõ. Không có cờ tự duyệt. Khi gặp confirm.request, Client::pump trả lời ngay theo ConfirmPolicy mặc định Deny trước khi trả sự kiện cho UI. SkyAgent hiện dừng và hiện lý do. Chưa có giao diện duyệt riêng từng lệnh rủi ro. Không bật Approve toàn phiên. Chưa nghiệm thu Drive và chưa hoàn tất toàn bộ milestone 1–6 của kế hoạch cũ.

Build lại trong C:\code\SkyAgent bằng PowerShell với checkout vendor-src\freefall ở 67d375713405aab12cea4bc5eadab121d822af71 và Cargo.lock đã ghim.

~~~powershell
$env:Path="$env:USERPROFILE\.cargo\bin;$env:Path"
$env:CARGO_HOME="$pwd\.cargo-local"
$env:CARGO_TARGET_DIR="$pwd\build"
$env:TEMP=$env:TMP="$pwd\.tmp"
cargo build --locked
cargo test --locked
cargo test --locked --manifest-path vendor-src/freefall/clients/Cargo.toml -p freefall-client-core --test session_fake
~~~

Test Dry-run dùng màn hình thật với ChatGPT được loại khỏi cargo test mặc định. Không có test nào bấm Allow thật.
