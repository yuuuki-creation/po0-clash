package main

/*
#include <stdint.h>
#include <stdlib.h>

typedef void (*po0_change_cb)(void* ctx, const char* change);

static inline void invoke_po0_change_cb(po0_change_cb cb, void* ctx, const char* change) {
    if (cb != NULL) {
        cb(ctx, change);
    }
}
*/
import "C"

import (
	"encoding/json"
	"sync"
	"sync/atomic"
	"unsafe"

	"github.com/yuuuki-creation/po0-clash/core-go/internal/core"
	"github.com/yuuuki-creation/po0-clash/core-go/internal/model"
)

var (
	handlesMu sync.RWMutex
	handles   = map[uint64]*core.Core{}
	nextID    atomic.Uint64
)

type envelope struct {
	Result any    `json:"result,omitempty"`
	Error  string `json:"error,omitempty"`
}

func respond(v any, err error) *C.char {
	var env envelope
	if err != nil {
		env.Error = err.Error()
	} else {
		env.Result = v
	}
	raw, _ := json.Marshal(env)
	return C.CString(string(raw))
}

//export po0_open
func po0_open(optionsJSON *C.char, cb C.po0_change_cb, ctx unsafe.Pointer) *C.char {
	var opts model.CoreOptions
	if optionsJSON != nil {
		if err := json.Unmarshal([]byte(C.GoString(optionsJSON)), &opts); err != nil {
			return respond(nil, err)
		}
	}
	c, err := core.Open(opts, func(change string) {
		if cb == nil {
			return
		}
		cs := C.CString(change)
		defer C.free(unsafe.Pointer(cs))
		C.invoke_po0_change_cb(cb, ctx, cs)
	})
	if err != nil {
		return respond(nil, err)
	}
	id := nextID.Add(1)
	handlesMu.Lock()
	handles[id] = c
	handlesMu.Unlock()
	return respond(map[string]uint64{"handle": id}, nil)
}

//export po0_call
func po0_call(handle C.uint64_t, method *C.char, paramsJSON *C.char) *C.char {
	handlesMu.RLock()
	c := handles[uint64(handle)]
	handlesMu.RUnlock()
	if c == nil {
		return respond(nil, errInvalidHandle)
	}
	var params []byte
	if paramsJSON != nil {
		params = []byte(C.GoString(paramsJSON))
	}
	res, err := c.Dispatch(C.GoString(method), params)
	return respond(res, err)
}

//export po0_close
func po0_close(handle C.uint64_t) {
	handlesMu.Lock()
	c := handles[uint64(handle)]
	delete(handles, uint64(handle))
	handlesMu.Unlock()
	if c != nil {
		c.Shutdown()
	}
}

//export po0_free
func po0_free(ptr *C.char) {
	if ptr != nil {
		C.free(unsafe.Pointer(ptr))
	}
}

type staticError string

func (e staticError) Error() string { return string(e) }

const errInvalidHandle = staticError("invalid core handle")

func main() {}
