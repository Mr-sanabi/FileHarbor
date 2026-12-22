# FileHarbor v1.0.0

FileHarbor shows what takes up space on an NTFS drive.

Download `FileHarbor-1.0.0-windows-x64.zip`, extract it into any folder and
run `FileHarbor.exe`. There is nothing to install.

## What is included

- Fast scanning of local NTFS drives and folders on 64-bit Windows 10 and 11.
- An expandable, sortable tree with logical and allocated sizes, file and
  folder counts, percentages and modification dates.
- A start screen with available drives, a folder picker and recent scans.
- Image filtering, preset and custom extension filters, and duplicate
  detection by file content.
- Rescan and Stop with restoration of the previous tree after cancellation.
- Native Windows context menus and Show in Explorer. Rename and Delete
  follow Windows permissions and confirmation behavior.
- Light and dark themes, keyboard shortcuts and display scaling.
- A portable archive with nothing to install. `FileHarbor.exe` loads system
  libraries only from the Windows system folder.
- Open source under the [MIT License](https://github.com/Mr-sanabi/FileHarbor/blob/v1.0.0/LICENSE). Third-party licenses are in
  [THIRD-PARTY-NOTICES.txt](https://github.com/Mr-sanabi/FileHarbor/blob/v1.0.0/THIRD-PARTY-NOTICES.txt).

## Requirements and permissions

FileHarbor needs 64-bit Windows 10 or 11 and a local NTFS drive. It reads NTFS
volumes with administrator rights. It can ask Windows to
restart with elevation when a scan is requested. The folder picker and native
Shell commands run with ordinary Explorer permissions. The scanner itself
opens the volume read-only.

Non-NTFS volumes and network shares cannot be scanned. Recognized unsupported
local volumes are labeled and disabled. A missing folder, unavailable
drive, or path to a file is reported before starting the scan.

## Known limitations

- The executable has no digital signature, so Windows may warn about an
  unknown publisher.
- Live volumes may change while a scan is running. Look for partial-size
  markers and the status line before relying on totals.
- WOF entries are displayed for size reporting and skipped by duplicate detection
  and Shell actions.
- Large trees can use substantial memory. The previous tree is temporarily
  hidden during Rescan.

See the [README](https://github.com/Mr-sanabi/FileHarbor#readme) for instructions and building from source.
