// ARM64 and x64 apps share the same 64-bit InprocServer32 path (#7896).
// Windows selects one half of this Arm64X DLL before calling either export.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <guiddef.h>

#ifdef _M_ARM64EC
static const WCHAR backend[] = L"rustyfiles_dialog_x64.dll";
#else
static const WCHAR backend[] = L"rustyfiles_dialog_arm64.dll";
#endif

extern IMAGE_DOS_HEADER __ImageBase;
typedef HRESULT (WINAPI *Factory)(REFCLSID, REFIID, void **);
static INIT_ONCE once = INIT_ONCE_STATIC_INIT;
static Factory factory;

// The host controls its working directory and search path. Load only the
// copy beside this DLL, even if the host has a DLL with the same name.
static HMODULE sibling(void) {
    WCHAR *path = HeapAlloc(GetProcessHeap(), 0, 32768 * sizeof(WCHAR));
    if (!path) return NULL;
    HMODULE module = NULL;
    DWORD n = GetModuleFileNameW((HMODULE)&__ImageBase, path, 32768);
    if (n && n < 32768) {
        while (n && path[n - 1] != L'\\') --n;
        if (n && n + ARRAYSIZE(backend) <= 32768) {
            for (DWORD i = 0; i < ARRAYSIZE(backend); ++i) path[n + i] = backend[i];
            module = LoadLibraryExW(path, NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
        }
    }
    HeapFree(GetProcessHeap(), 0, path);
    return module;
}

static BOOL CALLBACK resolve(PINIT_ONCE init, PVOID param, PVOID *context) {
    (void)init; (void)param; (void)context;
    HMODULE module = sibling();
    if (module) {
        factory = (Factory)GetProcAddress(module, "DllGetClassObject");
        if (factory) return TRUE;
        FreeLibrary(module);
    }
    // A cached registration can outlive an install. Going through COM
    // again would call us recursively, so ask Windows directly.
    module = LoadLibraryExW(L"comdlg32.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!module) return FALSE;
    factory = (Factory)GetProcAddress(module, "DllGetClassObject");
    if (factory) return TRUE;
    FreeLibrary(module);
    return FALSE;
}

__declspec(dllexport) HRESULT WINAPI DllGetClassObject(REFCLSID cls, REFIID iid, void **out) {
    if (!out) return E_POINTER;
    *out = NULL;
    if (!InitOnceExecuteOnce(&once, resolve, NULL, NULL)) return CLASS_E_CLASSNOTAVAILABLE;
    return factory(cls, iid, out);
}

// As in rf-dialog, callers may still hold objects from the loaded module.
__declspec(dllexport) HRESULT WINAPI DllCanUnloadNow(void) {
    return S_FALSE;
}
