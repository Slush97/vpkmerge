// Stand-in for an engine module the tool layer needs but neither retail nor the
// donor ships (build.sh compiles one per module with STUB_NAME, STUB_INTERFACE and
// STUB_TIER). Serves STUB_INTERFACE as a bare app system: the IAppSystem base
// methods succeed, every vtable slot logs its index through OutputDebugStringA
// (WINEDEBUG=warn+debugstr), so a code path that reaches the real module's methods
// shows which slot it wanted. BinaryProperties_GetValue is forwarded to a retail
// module in the generated .def so the build stamp matches.

typedef unsigned long long u64;

__declspec(dllimport) void __stdcall OutputDebugStringA(const char *s);

static void note(int slot)
{
	static const char hex[] = "0123456789abcdef";
	char msg[] = STUB_NAME " stub: vtable slot xx\n";
	int i = sizeof(STUB_NAME);
	while (msg[i] != 'x')
		i++;
	msg[i] = hex[(slot >> 4) & 15];
	msg[i + 1] = hex[slot & 15];
	OutputDebugStringA(msg);
}

// IAppSystem: Connect, Disconnect, QueryInterface, Init, Shutdown, PreShutdown,
// GetDependencies, GetTier (must sit below whatever depends on it; the
// resourcecompiler system is tier 3), Reconnect, IsSingleton, GetBuildType (release).
static const u64 slot_ret[64] = {1, 0, 0, 1, 0, 0, 0, STUB_TIER, 0, 1, 1};

#define SLOT(n) static u64 slot_##n(void *self) { (void)self; note(n); return slot_ret[n]; }
#define SLOT8(a, b, c, d, e, f, g, h) SLOT(a) SLOT(b) SLOT(c) SLOT(d) SLOT(e) SLOT(f) SLOT(g) SLOT(h)
SLOT8(0, 1, 2, 3, 4, 5, 6, 7)
SLOT8(8, 9, 10, 11, 12, 13, 14, 15)
SLOT8(16, 17, 18, 19, 20, 21, 22, 23)
SLOT8(24, 25, 26, 27, 28, 29, 30, 31)
SLOT8(32, 33, 34, 35, 36, 37, 38, 39)
SLOT8(40, 41, 42, 43, 44, 45, 46, 47)
SLOT8(48, 49, 50, 51, 52, 53, 54, 55)
SLOT8(56, 57, 58, 59, 60, 61, 62, 63)

#define REF8(a, b, c, d, e, f, g, h) slot_##a, slot_##b, slot_##c, slot_##d, slot_##e, slot_##f, slot_##g, slot_##h,
static void *const vtable[64] = {
	REF8(0, 1, 2, 3, 4, 5, 6, 7)
	REF8(8, 9, 10, 11, 12, 13, 14, 15)
	REF8(16, 17, 18, 19, 20, 21, 22, 23)
	REF8(24, 25, 26, 27, 28, 29, 30, 31)
	REF8(32, 33, 34, 35, 36, 37, 38, 39)
	REF8(40, 41, 42, 43, 44, 45, 46, 47)
	REF8(48, 49, 50, 51, 52, 53, 54, 55)
	REF8(56, 57, 58, 59, 60, 61, 62, 63)
};

static struct {
	void *const *vt;
} stub_system = {vtable};

static int same(const char *a, const char *b)
{
	while (*a && *a == *b) {
		a++;
		b++;
	}
	return *a == *b;
}

void *CreateInterface(const char *name, int *rc)
{
	int ok = name && same(name, STUB_INTERFACE);
	if (rc)
		*rc = ok ? 0 : 1;
	return ok ? &stub_system : 0;
}

unsigned char InstallSchemaBindings(const char *interface_name, void *schema_system)
{
	(void)interface_name;
	(void)schema_system;
	return 1;
}

int GetResourceManifestCount(void)
{
	return 0;
}

void GetResourceManifests(int count, void *out, void *arg)
{
	(void)count;
	(void)out;
	(void)arg;
}
