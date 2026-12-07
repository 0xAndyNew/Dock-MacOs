# MacDock — macOS Dock cho Windows 11 (Pure Rust)

[![Release](https://img.shields.io/github/v/release/0xAndyNew/Dock-MacOs?label=Download&style=flat-square)](https://github.com/0xAndyNew/Dock-MacOs/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows%2011-0078D6?style=flat-square&logo=windows11)](https://github.com/0xAndyNew/Dock-MacOs/releases/latest)
[![Language](https://img.shields.io/badge/Written%20in-Pure%20Rust-DEA584?style=flat-square&logo=rust)](https://www.rust-lang.org/)
[![License](https://img.shields.io/github/license/0xAndyNew/Dock-MacOs?style=flat-square)](LICENSE)

**MacDock** là thanh Dock chuẩn macOS viết hoàn toàn bằng **Pure Rust** (Win32 + `Windows.UI.Composition` + Direct2D + DirectWrite + DWM) thay thế mượt mà thanh Taskbar mặc định của Windows 11 với kính mờ **Liquid Glass**, phóng đại mượt 120–240Hz, **Spotlight Search** và hiệu ứng thu phóng **macOS Genie** chạy 100% trên GPU.

---<img width="1918" height="1079" alt="image" src="https://github.com/user-attachments/assets/28a39da5-32a8-4e9c-abeb-259be34a436f" />
<img width="1919" height="1075" alt="image" src="https://github.com/user-attachments/assets/c34f6836-c54b-49f3-951f-de1179f81be6" />




## Tải về & Cài đặt nhanh

Tải file cài đặt duy nhất tại trang **[GitHub Releases](https://github.com/0xAndyNew/Dock-MacOs/releases/latest)**:

1. Tải **`MacDock-Setup.exe`** từ bản phát hành mới nhất (`v0.10.28`).
2. Nhấn đúp để cài đặt (tự cài vào `%LOCALAPPDATA%\Programs\MacDock`, tạo shortcut Desktop / Start Menu, tùy chọn tự khởi động cùng Windows và hỗ trợ gỡ cài đặt chuẩn trong *Settings → Apps*).
3. Không cần cài thêm Visual C++ Redistributable hay runtime ngoài.

---

## Tính năng nổi bật

### 1. Giao diện kính mờ GPU (`Windows.UI.Composition`)
- **4 chất liệu kính mờ thời gian thực**: `Liquid Glass` (mặc định với lớp phủ khúc xạ 5 điểm dừng + viền chéo phản chiếu ánh sáng), `Standard Glass`, `Frosted Glass`, `Clear Glass`.
- Tự động đồng bộ **Dark / Light Mode** theo giao diện Windows 11.
- **Icon Windows nguyên bản không viền trắng**: hiển thị trực tiếp hình dáng gốc trong suốt độ phân giải cao (256px) của từng ứng dụng Windows 11, đi kèm **chấm xanh lá nổi bật** bên dưới các ứng dụng đang chạy.
- Kiến trúc **2 cửa sổ tách biệt** (`visual_hwnd` xuyên click + `input_hwnd` gọn theo thanh Dock) giúp vùng phía trên thanh Dock hoàn toàn không chặn thao tác ứng dụng.

### 2. Phóng đại & Hiệu ứng macOS Genie mượt ở đúng tần số quét màn hình
- **Phóng đại 0 độ trễ (120–240Hz)**: Cập nhật trực tiếp node GPU `SpriteVisual` mà không vẽ lại khung hình trên CPU, giữ phản hồi tức thời theo từng chuyển động chuột.
- **Hiệu ứng thu phóng Genie chuẩn macOS (GPU Composition Engine)**:
  - Cắt cửa sổ ở độ phân giải gốc thành các dải siêu mịn **3px (lên tới 400 dải GPU)** chạy bằng `ExpressionAnimation` + `ScalarKeyFrameAnimation` trực tiếp trên luồng Compositor của Windows DWM — không răng cưa, không giật khựng.
  - **Đồng bộ xuyên đa màn hình (3-tier minimize)**: cửa sổ trên màn hình phụ được thu nhỏ dứt khoát và đồng bộ sự kiện hệ thống `EVENT_SYSTEM_MINIMIZESTART` để bay mượt vào/ra từ đúng icon trên thanh Dock.
  - **Tùy chỉnh tốc độ thu/mở app** (`0.15s` Nhanh ↔ `0.80s` Chậm) trực tiếp trong Control Center, Settings hoặc menu chuột phải Dock.

### 3. Thay thế hoàn toàn Taskbar Windows 11
- **Tự động ẩn hoàn toàn Taskbar Windows 11 & khởi động tức thì**: ẩn `Shell_TrayWnd` & `Shell_SecondaryTrayWnd` trên đa màn hình, bỏ độ trễ Startup Delay của Windows 11, giữ ẩn xuyên suốt lúc Restart/Shutdown khi bật tự khởi động, và **khôi phục nguyên trạng 100%** khi thoát, crash hoặc nhấn phím tắt khẩn cấp.
- **Nút Windows Start** tích hợp ngay góc trái thanh Dock (click trái mở Start Menu tin cậy trên mọi cửa sổ, chuột phải mở menu nhanh Settings, Task Manager, Terminal, Explorer, Lock, Sleep, Restart, Shut Down).
- **Khởi chạy app 100% chuẩn Windows Explorer & tự phục hồi shortcut hỏng**: ủy quyền mở ứng dụng trực tiếp qua `explorer.exe` (`IShellDispatch2` + fallback `ShellExecuteExW` trên luồng nền STA), tự động nhận diện AUMID (`shell:AppsFolder\...`) cho ứng dụng Microsoft Store / UWP, tự chuyển đổi đường dẫn user & thư mục sau khi đổi tài khoản/reset Windows, tự thử tải lại icon sau khởi động và tự sửa đường dẫn khi app Electron cập nhật phiên bản.
- **Control Center & Khay hệ thống (`^ System Tray`) tích hợp ngay trên Dock**:
  - Gom gọn đồng hồ, ngày tháng, tên ứng dụng đang mở, thanh chỉnh kích thước Dock, độ phóng đại, chế độ hiển thị, âm lượng hệ thống và Wi-Fi.
  - Khay ứng dụng chạy nền (`^`) hiển thị gọn gàng tên chuẩn và icon của UniKey, EVKey, Zalo, KeePass, Lightshot, OneDrive, Discord, NVIDIA...; click trái đánh thức/mở đúng cửa sổ ẩn hoặc bảng điều khiển mà không bật cảnh báo trùng tiến trình, chuột phải để Ghim vào Dock / Đóng / Force Quit, cùng nút **`Win Tray`** hỗ trợ cả Windows 11 tiếng Anh & tiếng Việt.
- **Spotlight Search (`Alt + Space`, tùy chỉnh phím tắt)**: tìm kiếm siêu nhanh không phân biệt dấu tiếng Việt cho ứng dụng, cửa sổ đang mở, tệp/thư mục toàn Windows, phép tính nhanh và tìm Google; có tùy chọn bật/tắt icon kính lúp ngay trên Dock.
- **Huy hiệu đếm cửa sổ**: hiển thị số cửa sổ đang mở trên các ứng dụng có nhiều cửa sổ song song.

### 4. Ghim thông minh, Đa màn hình & Game Mode
- **4 chế độ hiển thị Dock (`Dock Display`)** chỉnh nhanh trong Settings hoặc chuột phải Dock:
  - **Luôn ghim (`Always Visible`)**: luôn hiển thị cố định ở đáy màn hình.
  - **Ghim chỉ ở màn hình chính / Desktop (`Desktop Only`)**: luôn ghim nổi bật khi ở màn hình nền Desktop và tự ẩn khi có bất kỳ cửa sổ ứng dụng nào đang mở trên màn hình chứa Dock (đưa chuột xuống cạnh đáy để gọi lại ngay).
  - **Tự ẩn thông minh (`Smart Auto-Hide`)**: chỉ trượt ẩn khi có cửa sổ mở/phóng to đè vào vùng đáy Dock.
  - **Luôn ẩn (`Always Auto-Hide`)**: luôn ẩn gọn và chỉ trượt lên khi đưa chuột chạm cạnh dưới màn hình.
- **2 chế độ đa màn hình (`Màn hình hiển thị`)**:
  - **Theo chuột (`Follow Mouse`)**: thanh Dock tự động di chuyển theo màn hình đang thao tác (hỗ trợ đầy đủ tọa độ âm và Per-Monitor DPI V2).
  - **Chỉ ghim ở màn hình chính Windows (`Primary Only`)**: khóa thanh Dock cố định duy nhất trên màn hình chính (Primary Monitor), không nhảy sang màn hình phụ.
- **Game Mode (Toàn màn hình)**: tự động phát hiện game/ứng dụng toàn màn hình để ẩn hoàn toàn thanh Dock và tạm tắt phím tắt Spotlight, không cản tầm nhìn hay làm mất focus khi chơi game.

### 5. Tương tác & Quản lý ứng dụng chuẩn macOS
- **Sắp xếp / Thêm / Gỡ trực tiếp & An toàn**:
  - Kéo ngang icon trên Dock để đổi vị trí; kéo ứng dụng đang chạy sang khu vực ghim để ghim nhanh (có hiệu ứng nảy xác nhận).
  - Kéo icon ra khỏi thanh Dock để gỡ ghim (`Remove`).
  - Kéo thả file `.exe` / `.lnk` / `.url` / `.bat` / `.cmd` / `.msc` / thư mục từ Explorer hoặc Desktop vào Dock để ghim an toàn (luôn dùng `DROPEFFECT_LINK/COPY`, không bao giờ di chuyển/xóa file gốc); thả file lên icon app để mở bằng app đó; thả chính xác lên icon **Trash** sẽ luôn hiện hộp thoại xác nhận Recycle Bin và chặn các thư mục gốc hệ thống.
  - Chuột phải chọn **`+ Add App to Dock...`** để thêm ứng dụng hoặc shortcut `.lnk` qua hộp thoại chuẩn Windows (giữ nguyên thuộc tính shortcut).
  - Kéo vạch ngăn cách dọc lên/xuống để thay đổi kích thước icon trực tiếp.
- **Context Menu chuẩn macOS + Windows**: chuột phải lên ứng dụng để chuyển cửa sổ, mở cửa sổ mới, **Chạy với quyền Administrator (UAC)**, ghim/gỡ ghim, mở thư mục gốc, ẩn hoặc đóng ứng dụng (**giữ phím `Alt` để đổi `Quit` thành `Force Quit`**).

---

## Phím tắt & An toàn khôi phục Taskbar

| Thao tác | Chức năng |
| --- | --- |
| `Alt + Space` | Mở / đóng **Spotlight Search** (có thể đổi phím tắt trong Settings) |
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
