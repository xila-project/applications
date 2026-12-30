
#if defined(__wasm__)
__attribute__((import_module("xila_v1"), import_name("graphics_call")))
#endif
int32_t xila_graphics_import(XilaGraphicsFunctionCall function, size_t argument_0,
                             size_t argument_1, size_t argument_2, size_t argument_3,
                             size_t argument_4, size_t argument_5, size_t argument_6,
                             uint32_t argument_count, void *result);

/* A color or style value as one call word. */
static inline size_t xila_graphics_pack(const void *value, size_t size) {
    size_t word = 0;
    __builtin_memcpy(&word, value, size);
    return word;
}

/* Core names the process first for native programs. The Wasm host knows the guest. */
static inline int32_t xila_graphics_call(const void *process, XilaGraphicsFunctionCall function,
                                         const size_t *words, uint32_t count, void *result) {
    (void)process;
    return xila_graphics_import(function, count > 0 ? words[0] : 0, count > 1 ? words[1] : 0,
                                count > 2 ? words[2] : 0, count > 3 ? words[3] : 0,
                                count > 4 ? words[4] : 0, count > 5 ? words[5] : 0,
                                count > 6 ? words[6] : 0, count, result);
}
