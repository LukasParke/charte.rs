module example.com/cheart/muxvendorsource

go 1.22

require (
	example.com/cheart/sharedmodels v0.0.0
	github.com/gorilla/mux v1.8.1
)

replace example.com/cheart/sharedmodels => ./vendor/example.com/cheart/sharedmodels
