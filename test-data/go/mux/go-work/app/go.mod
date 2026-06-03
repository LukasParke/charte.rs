module charte.rs/workapp

go 1.22

require (
	charte.rs/workmodels v0.0.0
	github.com/gorilla/mux v1.8.1
)

replace charte.rs/workmodels => ../models
