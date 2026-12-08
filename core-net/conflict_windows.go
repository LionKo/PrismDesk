//go:build windows

package main

import (
	"fmt"
	"os"
	"path/filepath"

	"golang.org/x/sys/windows"
	"golang.org/x/sys/windows/svc"
	"golang.org/x/sys/windows/svc/mgr"
)

// IsProcessElevated reports whether the current process holds Administrator or LocalSystem rights
// required to create a Wintun virtual adapter and configure Windows routing/NRPT rules.
func IsProcessElevated() bool {
	tok := windows.GetCurrentProcessToken()
	return tok.IsElevated()
}

// IsSystemTailscaleServiceRunning checks Windows SCM for an active official Tailscale service
// so PrismDesk's Wintun TUN mode NEVER creates conflicting 100.64.0.0/10 routes or DNS rules.
func IsSystemTailscaleServiceRunning() (bool, string) {
	m, err := mgr.Connect()
	if err != nil {
		// Non-admin read-only fallback via SC_MANAGER_CONNECT
		h, oerr := windows.OpenSCManager(nil, nil, windows.SC_MANAGER_CONNECT)
		if oerr != nil {
			return false, ""
		}
		defer windows.CloseServiceHandle(h)
		svcName, _ := windows.UTF16PtrFromString("Tailscale")
		sh, serr := windows.OpenService(h, svcName, windows.SERVICE_QUERY_STATUS)
		if serr != nil {
			return false, ""
		}
		defer windows.CloseServiceHandle(sh)
		var st windows.SERVICE_STATUS
		if qerr := windows.QueryServiceStatus(sh, &st); qerr != nil {
			return false, ""
		}
		if st.CurrentState == windows.SERVICE_RUNNING ||
			st.CurrentState == windows.SERVICE_START_PENDING ||
			st.CurrentState == windows.SERVICE_CONTINUE_PENDING {
			return true, "检测到官方 Tailscale 系统服务正在运行"
		}
		return false, ""
	}
	defer m.Disconnect()

	s, err := m.OpenService("Tailscale")
	if err != nil {
		return false, ""
	}
	defer s.Close()

	st, err := s.Query()
	if err != nil {
		return false, ""
	}
	if st.State == svc.Running || st.State == svc.StartPending || st.State == svc.ContinuePending {
		return true, "检测到官方 Tailscale 系统服务正在运行"
	}
	return false, ""
}

// FindWintunDLL checks for the WireGuard-signed wintun.dll next to prismdesk-net.exe.
func FindWintunDLL() (string, bool) {
	if exe, err := os.Executable(); err == nil {
		p := filepath.Join(filepath.Dir(exe), "wintun.dll")
		if info, serr := os.Stat(p); serr == nil && !info.IsDir() {
			return p, true
		}
	}
	if wd, err := os.Getwd(); err == nil {
		p := filepath.Join(wd, "wintun.dll")
		if info, serr := os.Stat(p); serr == nil && !info.IsDir() {
			return p, true
		}
	}
	return "", false
}

// CheckTunPrerequisites returns (capable, blockedReason, systemTailscaleRunning).
func CheckTunPrerequisites() (bool, string, bool) {
	if running, _ := IsSystemTailscaleServiceRunning(); running {
		return false, "检测到官方 Tailscale 系统服务正在运行。为避免虚拟网卡与 100.64.0.0/10 路由冲突，请先退出/停止（或卸载）官方 Tailscale 后再启用整机虚拟网卡模式。", true
	}
	if _, ok := FindWintunDLL(); !ok {
		return false, "未在程序目录找到官方签名驱动 wintun.dll，无法创建 Wintun 虚拟网卡。", false
	}
	if !IsProcessElevated() {
		return false, fmt.Sprintf("需要由 PrismDeskService 系统服务（或管理员权限）运行才能创建 Wintun 虚拟网卡。"), false
	}
	return true, "", false
}
