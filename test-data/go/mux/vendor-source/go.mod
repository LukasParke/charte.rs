module charte.rs/muxvendorsource

go 1.22

require (
	charte.rs/sharedmodels v0.0.0
	github.com/gorilla/mux v1.8.1
)

replace charte.rs/sharedmodels => ./vendor/charte.rs/sharedmodels
