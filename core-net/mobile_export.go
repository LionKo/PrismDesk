//go:build ios

// SPDX-License-Identifier: GPL-3.0-only
package main

import "C"
import "encoding/json"

var phone phoneNetwork

//export PDNetRequest
func PDNetRequest(op, arg *C.char) *C.char {
	result, err := phone.request(C.GoString(op), C.GoString(arg))
	if err != nil {
		result.Error = err.Error()
	}
	data, _ := json.Marshal(result)
	return C.CString(string(data))
}

func main() {}
