// Run from a different folder than the DLLs. No registry changes (#7896).
// Pass the absolute path of the bridge, then "windows" for the missing DLL test.
#include <windows.h>
#include <shobjidl.h>
#include <cstdio>
#include <string>

int wmain(int argc, wchar_t **argv) {
    if (argc < 2 || argc > 3 || FAILED(CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED))) return 1;
    auto bridge = LoadLibraryExW(argv[1], nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!bridge) {
        printf("LoadLibraryEx failed with %lu\n", GetLastError());
        return 1;
    }
    auto factory = reinterpret_cast<decltype(&DllGetClassObject)>(GetProcAddress(bridge, "DllGetClassObject"));
    auto unload = reinterpret_cast<decltype(&DllCanUnloadNow)>(GetProcAddress(bridge, "DllCanUnloadNow"));
    if (!factory || !unload || unload() != S_FALSE) return 1;
#ifdef _M_ARM64
    const auto name = L"rustyfiles_dialog_arm64.dll";
#else
    const auto name = L"rustyfiles_dialog_x64.dll";
#endif
    for (bool save : {false, true}) {
        IClassFactory *cf = nullptr;
        HRESULT hr = factory(save ? CLSID_FileSaveDialog : CLSID_FileOpenDialog, IID_PPV_ARGS(&cf));
        if (FAILED(hr)) return 1;
        IFileDialog *dialog = nullptr;
        hr = cf->CreateInstance(nullptr, IID_PPV_ARGS(&dialog));
        cf->Release();
        if (FAILED(hr)) return 1;
        FILEOPENDIALOGOPTIONS options;
        hr = dialog->GetOptions(&options);
        dialog->Release();
        if (FAILED(hr)) return 1;
        HMODULE loaded = GetModuleHandleW(name);
        if (argc == 3) {
            if (loaded || !GetModuleHandleW(L"comdlg32.dll")) return 1;
        } else {
            std::wstring path(argv[1]);
            path.replace(path.find_last_of(L'\\') + 1, std::wstring::npos, name);
            wchar_t actual[32768];
            if (!loaded || !GetModuleFileNameW(loaded, actual, 32768) || _wcsicmp(actual, path.c_str())) return 1;
        }
        printf("%s passed with %ls\n", save ? "Save" : "Open", loaded ? name : L"Windows");
    }
    CoUninitialize();
}
