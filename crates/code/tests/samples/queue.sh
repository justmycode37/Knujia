#!/bin/bash
MAX=3
# Goes. More.
go() { echo "$1" | grep x; }
function stop { go 1; }
export Y=2
