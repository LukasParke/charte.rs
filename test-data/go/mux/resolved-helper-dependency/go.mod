module example.com/cheart/muxresolvedhelper

go 1.22

require (
	example.com/cheart/helperdep v0.0.0
	github.com/gorilla/mux v1.8.1
)

replace example.com/cheart/helperdep => ./dependency
