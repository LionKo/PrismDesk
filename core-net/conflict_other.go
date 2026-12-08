//go:build !windows

package main

func IsProcessElevated() bool {
	return false
}

func IsSystemTailscaleServiceRunning() (bool, string) {
	return false, ""
}

func FindWintunDLL() (string, bool) {
	return "", false
}

func CheckTunPrerequisites() (bool, string, bool) {
	return false, "Wintun 整机虚拟网卡模式仅支持 Windows 平台", false
}
