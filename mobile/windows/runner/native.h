#ifndef RUNNER_NATIVE_H_
#define RUNNER_NATIVE_H_

#include <windows.h>

// Never freed: Dart's later load must get this module (architecture.md, Desktop Window).
inline HMODULE NativeLibrary() {
  static const HMODULE library = ::LoadLibraryExW(
      L"native.dll", nullptr,
      LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
  return library;
}

template <typename Function>
Function NativeFunction(const char* name) {
  const HMODULE library = NativeLibrary();
  return library == nullptr
             ? nullptr
             : reinterpret_cast<Function>(::GetProcAddress(library, name));
}

#endif  // RUNNER_NATIVE_H_
