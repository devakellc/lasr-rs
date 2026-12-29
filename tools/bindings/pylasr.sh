#!/bin/sh
# Remakes python/tests/pylasr.json: the JSON that pylasr writes for each stage (P8-2), that
# of lasR at the reference commit and that of its fork, whose other stages lasR does not
# have. Builds of pylasr only what writes the JSON, with nothing of the engine in it.
#
#   tools/bindings/pylasr.sh [python]
#
# Needs git, g++, pybind11 in that Python, and the headers of GDAL (libgdal-dev).
set -eu

python=${1:-python3}
root=$(cd "$(dirname "$0")/../.." && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# What the module asks of the engine when it is loaded.
cat > "$work/none.cpp" <<'END'
#include "LASRapi/api.h"
namespace api {
void lasfilterusage() {}
void lastransformusage() {}
bool is_indexed(std::string) { return false; }
unsigned long long getAvailableRAM() { return 0; }
unsigned long long getTotalRAM() { return 0; }
}
END

make() { # <repository> <commit> [<other source>]
    source=$work/$2
    git init -q "$source"
    git -C "$source" fetch -q --depth 1 "https://github.com/$1" "$2"
    git -C "$source" checkout -q FETCH_HEAD
    mkdir "$source/built"
    # shellcheck disable=SC2046 # words on purpose
    (cd "$source/built" && g++ -c -O0 -std=c++17 -fPIC -DUSING_PYTHON \
        $("$python" -m pybind11 --includes) $(gdal-config --cflags) \
        $(find ../src -type d | sed 's/^/-I/') \
        ../python/bindings.cpp ../src/LASRapi/api.cpp ../src/LASRapi/PipelineAPI_Impl.cpp \
        ../src/LASRapi/StageAPI_Impl.cpp ${3:+"../$3"} "$work/none.cpp" \
        && g++ -shared ./*.o -Wl,-z,lazy $(gdal-config --libs) -o pylasr.so)
    # Functions that are not there are looked for only when they are called.
    PYTHONPATH="$source/built:$root/python/tests" "$python" -c \
        'import os, sys; sys.setdlopenflags(os.RTLD_LAZY); import cases; cases.main()' \
        pylasr "$2"
}

make r-lidar/lasR c16f7aa913fdcdad23e0966850693570d5aaff7d
make devakellc/lasR 8c03848801c27d5e662b1be04489755109c2c0f2 src/LASRcore/Shape.cpp
