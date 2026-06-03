module example.com/cheart/workapp

go 1.22

require (
	example.com/cheart/workmodels v0.0.0
	github.com/gorilla/mux v1.8.1
)

replace example.com/cheart/workmodels => ../models
