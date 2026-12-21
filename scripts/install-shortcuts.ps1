# Creates "Phoenix" shortcuts on the Desktop and in the Start Menu for the release binary.
#
#   ./scripts/install-shortcuts.ps1                 # points at target\release\phoenix.exe
#   ./scripts/install-shortcuts.ps1 -Exe C:\path\phoenix.exe
#   ./scripts/install-shortcuts.ps1 -Remove         # deletes both shortcuts
#
# The shortcuts carry the app's AppUserModelID (Phoenix.Desktop, the id the window and
# the watcher notifications use), so the running window groups with them on the taskbar and
# "Pin to taskbar" pins a launcher that starts Phoenix. Windows 11 does not let programs pin
# themselves: start Phoenix from the shortcut, right-click its taskbar button, Pin to taskbar.
param(
    [string]$Exe,
    [switch]$Remove
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
if (-not $Exe) { $Exe = Join-Path $Root 'target\release\phoenix.exe' }
$AppId = 'Phoenix.Desktop'

$desktop = [Environment]::GetFolderPath('Desktop')
$programs = [Environment]::GetFolderPath('Programs')
$links = @((Join-Path $desktop 'Phoenix.lnk'), (Join-Path $programs 'Phoenix.lnk'))

if ($Remove) {
    foreach ($l in $links) {
        if (Test-Path $l) { Remove-Item $l; Write-Host "removed $l" }
    }
    return
}
if (-not (Test-Path $Exe)) {
    throw "Not found: $Exe (run cargo build --release -p phoenix-gui first)"
}
$Exe = (Resolve-Path $Exe).Path

Add-Type -Language CSharp -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Runtime.InteropServices.ComTypes;

public static class PhoenixShortcut {
    [ComImport, Guid("00021401-0000-0000-C000-000000000046")]
    class CShellLink {}

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("000214F9-0000-0000-C000-000000000046")]
    interface IShellLinkW {
        void GetPath([Out, MarshalAs(UnmanagedType.LPWStr)] System.Text.StringBuilder f, int c, IntPtr fd, uint fl);
        void GetIDList(out IntPtr p);
        void SetIDList(IntPtr p);
        void GetDescription([Out, MarshalAs(UnmanagedType.LPWStr)] System.Text.StringBuilder s, int c);
        void SetDescription([MarshalAs(UnmanagedType.LPWStr)] string s);
        void GetWorkingDirectory([Out, MarshalAs(UnmanagedType.LPWStr)] System.Text.StringBuilder s, int c);
        void SetWorkingDirectory([MarshalAs(UnmanagedType.LPWStr)] string s);
        void GetArguments([Out, MarshalAs(UnmanagedType.LPWStr)] System.Text.StringBuilder s, int c);
        void SetArguments([MarshalAs(UnmanagedType.LPWStr)] string s);
        void GetHotkey(out short k);
        void SetHotkey(short k);
        void GetShowCmd(out int c);
        void SetShowCmd(int c);
        void GetIconLocation([Out, MarshalAs(UnmanagedType.LPWStr)] System.Text.StringBuilder s, int c, out int i);
        void SetIconLocation([MarshalAs(UnmanagedType.LPWStr)] string s, int i);
        void SetRelativePath([MarshalAs(UnmanagedType.LPWStr)] string s, uint r);
        void Resolve(IntPtr h, uint f);
        void SetPath([MarshalAs(UnmanagedType.LPWStr)] string s);
    }

    [StructLayout(LayoutKind.Sequential, Pack = 4)]
    struct PROPERTYKEY { public Guid fmtid; public uint pid; }

    [StructLayout(LayoutKind.Explicit)]
    struct PROPVARIANT {
        [FieldOffset(0)] public ushort vt;
        [FieldOffset(8)] public IntPtr p;
        [FieldOffset(16)] public IntPtr pad;
    }

    [ComImport, InterfaceType(ComInterfaceType.InterfaceIsIUnknown), Guid("886D8EEB-8CF2-4446-8D02-CDBA1DBDCF99")]
    interface IPropertyStore {
        void GetCount(out uint c);
        void GetAt(uint i, out PROPERTYKEY k);
        void GetValue(ref PROPERTYKEY k, out PROPVARIANT v);
        void SetValue(ref PROPERTYKEY k, ref PROPVARIANT v);
        void Commit();
    }

    public static void Create(string lnk, string exe, string dir, string appId, string desc) {
        var link = (IShellLinkW)new CShellLink();
        link.SetPath(exe);
        link.SetWorkingDirectory(dir);
        link.SetIconLocation(exe, 0);
        link.SetDescription(desc);
        var store = (IPropertyStore)link;
        // PKEY_AppUserModel_ID = {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, 5
        var key = new PROPERTYKEY { fmtid = new Guid("9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3"), pid = 5 };
        var value = new PROPVARIANT { vt = 31 /* VT_LPWSTR */, p = Marshal.StringToCoTaskMemUni(appId) };
        try {
            store.SetValue(ref key, ref value);
            store.Commit();
        } finally {
            Marshal.FreeCoTaskMem(value.p);
        }
        ((IPersistFile)link).Save(lnk, true);
    }
}
'@

foreach ($l in $links) {
    [PhoenixShortcut]::Create($l, $Exe, (Split-Path -Parent $Exe), $AppId, 'Phoenix - 4chan client')
    Write-Host "created $l -> $Exe"
}
# Ask Explorer to pick up the new icon (harmless if nothing was cached).
if (Get-Command ie4uinit.exe -ErrorAction SilentlyContinue) { ie4uinit.exe -show }
