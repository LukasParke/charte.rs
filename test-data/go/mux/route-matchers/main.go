package main

import (
	"net/http"

	"github.com/gorilla/mux"
)

func main() {
	r := mux.NewRouter()
	r.HandleFunc("/articles/{id:[0-9]+}", article).Methods("GET", "HEAD")
	r.Host("{tenant}.example.com").Path("/tenant").HandlerFunc(tenant)
	r.HandleFunc("/secure", secure).Schemes("https").Methods("GET")
	http.ListenAndServe(":8080", r)
}

func article(w http.ResponseWriter, r *http.Request) {
	id := mux.Vars(r)["id"]
	w.Write([]byte(id))
}

func tenant(w http.ResponseWriter, r *http.Request) {
	w.WriteHeader(http.StatusNoContent)
}

func secure(w http.ResponseWriter, r *http.Request) {
	w.WriteHeader(http.StatusNoContent)
}
