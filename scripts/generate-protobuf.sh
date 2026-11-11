#!/usr/bin/env bash
# Regenerate Python gRPC bindings from proto/device.proto (SpaceX local Device API).
# Upstream commit recorded in proto/UPSTREAM.txt.
set -euo pipefail
cd "$(dirname "$0")/.."
PY=backend/.venv/bin/python
OUT=backend/app/generated
mkdir -p "$OUT"; touch "$OUT/__init__.py"
"$PY" -m grpc_tools.protoc -I proto --python_out="$OUT" --pyi_out="$OUT" --grpc_python_out="$OUT" proto/device.proto
# make the generated stub import package-relative
sed -i 's/^import device_pb2 as device__pb2/from . import device_pb2 as device__pb2/' "$OUT/device_pb2_grpc.py"
echo "generated: $(ls $OUT)"
