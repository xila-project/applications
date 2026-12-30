# Build the three examples with Zig, which contains Clang and the C library of WASI:
#   make
# Build the C and C++ examples with Clang 22 and a WASI sysroot:
#   make c cpp CC="clang-22 --target=wasm32-wasip1 --sysroot=<directory>"
OUTPUT = ../../target/examples
INCLUDE = ../../executables/wasm/include
CC = zig cc -target wasm32-wasi
CXX = $(CC)
FLAGS = -I $(INCLUDE) -Oz -Wall -Wextra -Werror -s -Wl,-z,stack-size=16384
HEADER = $(INCLUDE)/xila/graphics.h

.PHONY: all c cpp zig
all: c cpp zig
c: $(OUTPUT)/window_c.wasm
cpp: $(OUTPUT)/window_cpp.wasm
zig: $(OUTPUT)/window_zig.wasm

$(OUTPUT)/window_c.wasm: window.c $(HEADER) | $(OUTPUT)
	$(CC) $(FLAGS) -o $@ window.c

$(OUTPUT)/window_cpp.wasm: window.cpp $(HEADER) | $(OUTPUT)
	$(CXX) $(FLAGS) -fno-exceptions -fno-rtti -o $@ window.cpp

$(OUTPUT)/window_zig.wasm: window.zig $(HEADER) | $(OUTPUT)
	zig translate-c -target wasm32-wasi -lc $(HEADER) > $(OUTPUT)/xila.zig
	zig build-exe -target wasm32-wasi -lc -O ReleaseSmall -fstrip --stack 16384 \
	  --dep xila -Mroot=window.zig -Mxila=$(OUTPUT)/xila.zig -femit-bin=$@

$(OUTPUT):
	mkdir -p $@
