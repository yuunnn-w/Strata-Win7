/* Win7 link thunk: bind CoTaskMemAlloc to ole32.dll instead of combase.dll.

   The `windows` crate asks for this export from combase.dll, and combase.dll only exists from
   Windows 8 on: a binary that imports it fails to load on Windows 7.  The same function is
   exported by ole32.dll on 6.1 and is still there (as a forwarder) on newer systems, so this
   object defines the import thunk the caller actually references and resolves the real function
   from ole32.dll at runtime.

   No headers: this file is compiled with `cl /c` by the crate's build script, which runs before
   the Windows SDK include paths are known to be usable. */

typedef void *(*co_task_mem_alloc_fn)(unsigned long long bytes);

__declspec(dllimport) void *LoadLibraryExW(const unsigned short *name, void *file, unsigned int flags);
__declspec(dllimport) void *GetProcAddress(void *module, const char *name);

static co_task_mem_alloc_fn real_co_task_mem_alloc;

static void *win7_co_task_mem_alloc(unsigned long long bytes) {
    if (real_co_task_mem_alloc == 0) {
        const unsigned short ole32[] = {'o','l','e','3','2','.','d','l','l',0};
        void *module = LoadLibraryExW(ole32, 0, 0x00000001 /* LOAD_WITH_ALTERED_SEARCH_PATH */);
        real_co_task_mem_alloc = (co_task_mem_alloc_fn) GetProcAddress(module, "CoTaskMemAlloc");
    }
    return real_co_task_mem_alloc ? real_co_task_mem_alloc(bytes) : 0;
}

/* The symbol the import library / raw-dylib stub would have provided. Defining it here keeps the
   linker from pulling the combase.dll import at all. */
void *(*const __imp_CoTaskMemAlloc)(unsigned long long bytes) = win7_co_task_mem_alloc;
