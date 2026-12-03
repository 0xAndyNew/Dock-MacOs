# MacDock — macOS Dock cho Windows 11 (Pure Rust)

[![Release](https://img.shields.io/github/v/release/0xAndyNew/Doc-MacOs?label=Download&style=flat-square)](https://github.com/0xAndyNew/Doc-MacOs/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows%2011-0078D6?style=flat-square&logo=windows11)](https://github.com/0xAndyNew/Doc-MacOs/releases/latest)
[![Language](https://img.shields.io/badge/Written%20in-Pure%20Rust-DEA584?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/github/license/0xAndyNew/Doc-MacOs?style=flat-square)](LICENSE)

**MacDock** là thanh Dock chuẩn macOS viết hoàn toàn bằng **Pure Rust** (Win32 + `Windows.UI.Composition` + Direct2D + DirectWrite + DWM) thay thế mượt mà thanh Taskbar mặc định của Windows 11 với kính mờ **Liquid Glass**, phóng đại mượt 120–240Hz và hiệu ứng thu phóng **macOS Genie** chạy 100% trên GPU.

---

## Tải về & Cài đặt nhanh

Tải file cài đặt duy nhất tại trang **[GitHub Releases](https://github.com/0xAndyNew/Doc-MacOs/releases/latest)**:

1. Tải **`MacDock-Setup.exe`** từ bản phát hành mới nhất (`v0.10.12`).
2. Nhấn đúp để cài đặt (tự cài vào `%LOCALAPPDATA%\Programs\MacDock`, tạo shortcut Desktop / Start Menu, tùy chọn tự khởi động cùng Windows và hỗ trợ gỡ cài đặt chuẩn trong *Settings → Apps*).
3. Không cần cài thêm Visual C++ Redistributable hay runtime ngoài.

---

## Tính năng nổi bật

### 1. Giao diện kính mờ GPU (`Windows.UI.Composition`)
- **4 chất liệu kính mờ thời gian thực**: `Liquid Glass` (mặc định với lớp phủ khúc xạ 5 điểm dừng + viền chéo phản chiếu ánh sáng), `Standard Glass`, `Frosted Glass`, `Clear Glass`.
- Tự động đồng bộ **Dark / Light Mode** theo giao diện Windows 11.
- Kiến trúc **2 cửa sổ tách biệt** (`visual_hwnd` xuyên click + `input_hwnd` gọn theo thanh Dock) giúp vùng phía trên thanh Dock hoàn toàn không chặn thao tác ứng dụng.

### 2. Phóng đại & Hiệu ứng macOS Genie mượt ở đúng tần số quét màn hình
- **Phóng đại 0 độ trễ (120–240Hz)**: Cập nhật trực tiếp node GPU `SpriteVisual` mà không vẽ lại khung hình trên CPU, giữ phản hồi tức thời theo từng chuyển động chuột.
- **Hiệu ứng thu phóng Genie chuẩn macOS (GPU Composition Engine)**:
  - Cắt cửa sổ ở độ phân giải gốc thành các dải siêu mịn **3px (lên tới 400 dải GPU)** chạy bằng `ExpressionAnimation` + `ScalarKeyFrameAnimation` trực tiếp trên luồng Compositor của Windows DWM — không răng cưa, không giật khựng.
  - Hỗ trợ **xuyên đa màn hình**: cửa sổ mở trên màn hình phụ vẫn bay mượt vào/ra từ đúng icon trên thanh Dock.
  - **Tùy chỉnh tốc độ thu/mở app** (`0.15s` Nhanh ↔ `0.80s` Chậm) trực tiếp trong Control Center, Settings hoặc menu chuột phải Dock.
  - **Chấm xanh lá nổi bật** bên dưới biểu tượng các ứng dụng đang chạy.

### 3. Thay thế hoàn toàn Taskbar Windows 11
- **Tự động ẩn hoàn toàn Taskbar Windows 11 & khởi động tức thì** (`Shell_TrayWnd` & `Shell_SecondaryTrayWnd` trên đa màn hình, bỏ độ trễ Startup Delay của Windows 11, giữ ẩn xuyên suốt lúc Restart/Shutdown khi bật tự khởi động, và **khôi phục nguyên trạng 100%** khi thoát, crash hoặc nhấn phím tắt khẩn cấp).
- **Nút Windows Start** tích hợp ngay góc trái thanh Dock (click trái mở Start Menu, chuột phải mở menu nhanh Settings, Task Manager, Terminal, Explorer, Lock, Sleep, Restart, Shut Down).
- **Icon Windows sắc nét nguyên bản & tự phục hồi shortcut hỏng** (tự động trích xuất độ phân giải cao 256px, hỗ trợ Control Panel / MMC / WindowsApps và tự sửa đường dẫn khi shortcut Desktop bị dọn hoặc app Electron cập nhật phiên bản).
- **Control Center & Khay hệ thống (`^ System Tray`) tích hợp ngay trên Dock**: gom gọn đồng hồ, ngày tháng, tên ứng dụng đang mở, khay ứng dụng chạy nền (`^` cho NVIDIA, Zalo, UniKey, EVKey, KeePass, Discord... hiển thị tên + tooltip đầy đủ, click trái mở/khôi phục cửa sổ thu nhỏ chuẩn Windows, chuột phải để Ghim vào Dock / Đóng / Force Quit), thanh chỉnh kích thước Dock, độ phóng đại, chế độ Ghim / Tự ẩn, âm lượng hệ thống và Wi-Fi.
- **Spotlight Search (`Alt + Space`, tùy chỉnh phím tắt)**: tìm kiếm siêu nhanh không phân biệt dấu tiếng Việt cho ứng dụng, cửa sổ đang mở, tệp/thư mục toàn Windows, phép tính nhanh và tìm Google; có tùy chọn bật/tắt icon kính lúp ngay trên Dock.
- **Huy hiệu đếm cửa sổ & ghim ứng dụng UWP/Microsoft Store**: tự động nhận diện AUMID (`shell:AppsFolder\...`) để ghim/mở các ứng dụng Store (Terminal, Calculator, Settings, Photos...) bền vững kể cả sau khi cập nhật.

### 4. Tương tác & Quản lý ứng dụng chuẩn macOS
- **Sắp xếp / Thêm / Gỡ trực tiếp & An toàn**:
  - Kéo ngang icon trên Dock để đổi vị trí; kéo ứng dụng đang chạy sang khu vực ghim để ghim nhanh (có hiệu ứng nảy xác nhận).
  - Kéo icon ra khỏi thanh Dock để gỡ ghim (`Remove`).
  - Kéo thả file `.exe` / `.lnk` / thư mục từ Explorer hoặc Desktop vào Dock để ghim an toàn (luôn dùng `DROPEFFECT_LINK/COPY`, không bao giờ di chuyển/xóa file gốc); thả file lên icon app để mở bằng app đó; thả chính xác lên icon **Trash** sẽ luôn hiện hộp thoại xác nhận Recycle Bin và chặn các thư mục gốc hệ thống.
  - Chuột phải chọn **`+ Add App to Dock...`** để thêm ứng dụng qua hộp thoại chuẩn Windows.
  - Kéo vạch ngăn cách dọc lên/xuống để thay đổi kích thước icon trực tiếp.
- **Tự ẩn thông minh (Intelligent Auto-Hide)** & **Đa màn hình (Follow Mouse)**:
  - Tự trượt ẩn khi mở/phóng to ứng dụng đè vùng đáy; đưa chuột chạm cạnh dưới màn hình là Dock tự hiện lại mượt mà.
  - Hỗ trợ chuyển Dock sang màn hình đang sử dụng và đầy đủ tọa độ âm / Per-Monitor DPI V2.
- **Context Menu chuẩn macOS**: chuột phải lên ứng dụng để chuyển cửa sổ, mở cửa sổ mới, ghim/gỡ ghim, mở thư mục gốc, ẩn hoặc đóng ứng dụng (**giữ phím `Alt` để đổi `Quit` thành `Force Quit`**).

---

## Phím tắt & An toàn khôi phục Taskbar

| Thao tác | Chức năng |
| --- | --- |
| `Ctrl + Shift + Alt + T` | Phím tắt khẩn cấp bật/tắt ngay thanh Taskbar gốc của Windows |
| Chuột phải nút Start hoặc Dock → `Restore Windows Taskbar & Quit` | Thoát MacDock và khôi phục hoàn toàn Taskbar Windows |

- Trạng thái gốc của thanh Taskbar Windows được sao lưu tại `%LOCALAPPDATA%\MacDock\taskbar-original` và tự động khôi phục khi thoát ứng dụng.
- File cấu hình được lưu tại `%APPDATA%\MacDock\config.toml`.

---

## Tự build từ mã nguồn

Yêu cầu: Windows 11 và [Rust toolchain](https://rustup.rs/).

```powershell
# Chạy kiểm thử tự động
cargo test

# Build bản release và đóng gói 1 file cài đặt duy nhất MacDock-Setup.exe
powershell -ExecutionPolicy Bypass -File .\build-release.ps1
```

File cài đặt đầu ra sẽ nằm tại `.\MacDock-Setup.exe`.

---

## Giấy phép

Phát hành theo giấy phép trong tệp [LICENSE](LICENSE).
