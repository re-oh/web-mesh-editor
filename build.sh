#!/bin/bash

echo "building server.."
cargo build --package server
echo "done"

echo "building wasm.."
wasm-pack build ./wasm-backend --out-dir ../web/pkg --target web
echo "done"

echo "building bin.."
cargo build --package web-gpu
echo "done"
