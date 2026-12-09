# 用 Windows Restart Manager API 查询占用指定文件的进程（只读查询）
param([string]$FilePath)

$signature = @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;

public static class RmLocker
{
    [StructLayout(LayoutKind.Sequential)]
    struct RM_UNIQUE_PROCESS { public int dwProcessId; public System.Runtime.InteropServices.ComTypes.FILETIME ProcessStartTime; }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    struct RM_PROCESS_INFO
    {
        public RM_UNIQUE_PROCESS Process;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 256)] public string strAppName;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 64)] public string strServiceShortName;
        public int ApplicationType;
        public uint AppStatus;
        public uint TSSessionId;
        [MarshalAs(UnmanagedType.Bool)] public bool bRestartable;
    }

    [DllImport("rstrtmgr.dll", CharSet = CharSet.Unicode)]
    static extern int RmStartSession(out uint pSessionHandle, int dwSessionFlags, string strSessionKey);
    [DllImport("rstrtmgr.dll")]
    static extern int RmEndSession(uint pSessionHandle);
    [DllImport("rstrtmgr.dll", CharSet = CharSet.Unicode)]
    static extern int RmRegisterResources(uint pSessionHandle, uint nFiles, string[] rgsFilenames, uint nApplications, RM_UNIQUE_PROCESS[] rgApplications, uint nServices, string[] rgsServiceNames);
    [DllImport("rstrtmgr.dll")]
    static extern int RmGetList(uint dwSessionHandle, out uint pnProcInfoNeeded, ref uint pnProcInfo, [In, Out] RM_PROCESS_INFO[] rgAffectedApps, ref uint lpdwRebootReasons);

    public static List<string> WhoIsLocking(string path)
    {
        var result = new List<string>();
        uint handle;
        string key = Guid.NewGuid().ToString();
        int res = RmStartSession(out handle, 0, key);
        if (res != 0) { result.Add("RmStartSession failed: " + res); return result; }
        try
        {
            res = RmRegisterResources(handle, 1, new[] { path }, 0, null, 0, null);
            if (res != 0) { result.Add("RmRegisterResources failed: " + res); return result; }
            uint pnProcInfoNeeded = 0, pnProcInfo = 0, rebootReasons = 0;
            res = RmGetList(handle, out pnProcInfoNeeded, ref pnProcInfo, null, ref rebootReasons);
            if (res == 234) // ERROR_MORE_DATA
            {
                var info = new RM_PROCESS_INFO[pnProcInfoNeeded];
                pnProcInfo = pnProcInfoNeeded;
                res = RmGetList(handle, out pnProcInfoNeeded, ref pnProcInfo, info, ref rebootReasons);
                if (res == 0)
                {
                    for (int i = 0; i < pnProcInfo; i++)
                        result.Add(info[i].Process.dwProcessId + " | " + info[i].strAppName + " | svc=" + info[i].strServiceShortName);
                }
                else result.Add("RmGetList(2) failed: " + res);
            }
            else if (res == 0) result.Add("(no locking process reported)");
            else result.Add("RmGetList failed: " + res);
        }
        finally { RmEndSession(handle); }
        return result;
    }
}
'@

Add-Type -TypeDefinition $signature -Language CSharp
[RmLocker]::WhoIsLocking($FilePath) | ForEach-Object { Write-Output $_ }
