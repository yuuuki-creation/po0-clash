//go:build !darwin && !windows

package engine

func SetSystemProxy(port uint16, bypass []string) error { return nil }
func ClearSystemProxy()                                 {}
