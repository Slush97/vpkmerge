// tier0 proxy for the CSDK 12 modeldoc_utils.dll on a current retail tier0.
// Every other import is forwarded to tier0.dll by tshim.def; these are the
// symbols retail tier0 no longer exports.

typedef unsigned char u8;
typedef unsigned short u16;
typedef unsigned int u32;

__declspec(dllimport) int __stdcall InitializeCriticalSectionAndSpinCount(void *cs, u32 spin);
__declspec(dllimport) void __stdcall EnterCriticalSection(void *cs);
__declspec(dllimport) void __stdcall LeaveCriticalSection(void *cs);
__declspec(dllimport) int __stdcall TryEnterCriticalSection(void *cs);
__declspec(dllimport) void __stdcall DeleteCriticalSection(void *cs);
__declspec(dllimport) u32 __stdcall GetCurrentThreadId(void);

// Old CThreadMutex, 0x38 bytes (array stride in modeldoc_utils). Its inlined
// Unlock zeroes owner and calls LeaveCriticalSection on cs directly, so cs must
// sit at +0 and owner at +0x28.
typedef struct {
	u8 cs[40];
	u32 owner;
	u16 lock_count;
	u8 trace;
	u8 pad;
	const char *name;
} OldMutex;

OldMutex *shim_mutex_ctor(OldMutex *m, const char *name)
{
	InitializeCriticalSectionAndSpinCount(m->cs, 4000);
	m->owner = 0;
	m->lock_count = 0;
	m->trace = 0;
	m->name = name;
	return m;
}

void shim_mutex_default_ctor(OldMutex *m)
{
	shim_mutex_ctor(m, 0);
}

void shim_mutex_dtor(OldMutex *m)
{
	DeleteCriticalSection(m->cs);
}

void shim_mutex_lock(OldMutex *m, const char *file, int line)
{
	(void)file;
	(void)line;
	EnterCriticalSection(m->cs);
	m->owner = GetCurrentThreadId();
}

u8 shim_mutex_trylock(OldMutex *m, const char *file, int line)
{
	(void)file;
	(void)line;
	if (!TryEnterCriticalSection(m->cs))
		return 0;
	m->owner = GetCurrentThreadId();
	return 1;
}

void shim_mutex_unlock(OldMutex *m, const char *file, int line)
{
	(void)file;
	(void)line;
	m->owner = 0;
	LeaveCriticalSection(m->cs);
}

// Only caller reads tools/model_archetypes.txt into a context type retail tier0
// no longer has; neither retail nor CSDK 12 ships that file, so "not found" is
// what the original returned too.
u8 shim_load_kv3_from_file(void *ctx, void *err, const char *file, const char *path_id,
                           const void *format, u32 flags)
{
	(void)ctx; (void)err; (void)file; (void)path_id; (void)format; (void)flags;
	return 0;
}

u8 g_bUpdateStringTokenDatabase = 0;
