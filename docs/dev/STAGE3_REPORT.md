# Stage 3 — Click the right thing

Đã triển khai trên nhánh stage3 trong bản sao. Drive toàn màn hình trên Windows chỉ gửi bảng khi xác minh được owner. Client gắn từng ảnh với HWND, tiến trình và thời điểm khởi chạy, dùng CoreWindow cho ứng dụng Store. Khi đổi cửa sổ, bảng cũ hết hiệu lực. Luồng UIA có hạn chờ 300 ms, bỏ qua ô mật khẩu, phần tử ngoài ảnh và cửa sổ SkyAgent. Nếu quá hạn, client gửi bảng rỗng.

Brain ghép bảng theo frame cho planner và gate. Prompt Windows ưu tiên #N, rồi point, cuối cùng mới dùng tọa độ. Dexter nhận vùng cắt cửa sổ trước. Mỗi dòng được đổi về tọa độ toàn màn hình, qua gate và client. Client kiểm tra lại đích trước thao tác. Khi trượt, kể cả done chưa click, hoặc stale_target, planner được thử lại tối đa hai lần với ảnh mới. Không tự phát lại input đã gửi một phần.

## Kiểm thử

- Rust với CARGO_TARGET_DIR trong bản sao, cargo test --locked --offline -p freefall-client-core -p freefall-windows --lib --test session_fake --test spec. 182 đạt, 1 đánh dấu bỏ qua.
- WSL với brain-venv, PYTHONPATH=src và -p no:cacheprovider. Nhóm test_elements, test_element_text, test_pointer, test_gate*, test_platform và test_windows_policy đều đạt. Chạy lại test_pointer, test_elements và test_platform sau chỉnh sửa cuối, 62 đạt.
- Fake backend và Dexter giả kiểm tra owner, đổi cửa sổ cùng tiến trình, stale_target, lọc mật khẩu, bảng rỗng khi backend báo timeout, từ chối đích bị che, đổi tọa độ và giới hạn thử lại.

## Chưa xác minh

Không chạy Drive thật, đọc UIA ứng dụng thật hay gửi input thật. Chưa đo độ trễ UIA thực tế hoặc thử Telegram. Dexter cần cấu hình FREEFALL_POINTER và địa chỉ máy chủ như trước. Vùng cắt là hình chữ nhật trên ảnh màn hình nên có thể chứa phần cửa sổ khác che lên. Client từ chối điểm bị che. Việc kiểm tra tên chat và kết quả hiển thị trong phần này dựa vào hướng dẫn planner và gate hiện có.
