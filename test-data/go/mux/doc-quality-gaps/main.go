package main

import (
	"encoding/json"
	"errors"
	"net/http"
	"time"

	"github.com/gorilla/mux"

	"example.com/cheart/muxdocqualitygaps/internal/model"
	"example.com/cheart/muxdocqualitygaps/internal/platformweb"
	"example.com/cheart/muxdocqualitygaps/internal/storage"
	"example.com/cheart/muxdocqualitygaps/internal/warehouse"
)

type Application struct {
	Repository storage.Repository `json:"repository"`
	Config     *model.Config      `json:"config"`
}

type ApiUsageService struct {
	app      *Application
	metadata warehouse.Repository
}

func main() {
	service := &ApiUsageService{}
	http.ListenAndServe(":8080", service.buildRoutes())
}

func (s *ApiUsageService) buildRoutes() *mux.Router {
	r := platformweb.NewRouter()

	r.Handle("/public/session", platformweb.Anonymous()(http.HandlerFunc(s.sessionStatus))).Methods("GET")
	r.Handle("/public/session/submission", platformweb.Anonymous()(http.HandlerFunc(s.submitSession))).Methods("POST")

	sub := r.PathPrefix("/usage").Subrouter()
	sub.Use(platformweb.AuthMiddleware("usage:read"))
	sub.Use(ExtractOptions())

	sub.HandleFunc("/count", s.countHandler).Methods("GET")
	sub.HandleFunc("/summary", s.summaryHandler).Methods("GET")
	sub.HandleFunc("/test/timeout", s.timeoutHandler).Methods("GET")

	return r
}

func (s *ApiUsageService) sessionStatus(w http.ResponseWriter, r *http.Request) {
	response := model.SessionStatusResponse{
		Authenticated: true,
		TenantID:      "tenant-123",
		Region:        "us-east",
	}

	platformweb.WriteJSON(r.Context(), w, response)
}

func (s *ApiUsageService) submitSession(w http.ResponseWriter, r *http.Request) {
	payload := &model.SubmitSessionRequest{}
	if err := json.NewDecoder(r.Body).Decode(payload); err != nil {
		platformweb.BadRequest(r.Context(), w, errors.New("invalid request body"))
		return
	}

	response := &model.SubmitSessionResponse{
		ResponseMessage: payload.Message,
		ResponseCount:   payload.Count,
	}

	platformweb.WriteJSON(r.Context(), w, response)
}

func (s *ApiUsageService) countHandler(w http.ResponseWriter, r *http.Request) {
	options := queryOptionsFromContext(r)
	if options == nil {
		platformweb.InternalServerError(r.Context(), w, errors.New("query options missing"))
		return
	}

	results, err := s.app.Repository.TotalCount("tenant-123", options)
	if err != nil {
		platformweb.InternalServerError(r.Context(), w, err)
		return
	}

	platformweb.WriteJSON(r.Context(), w, results)
}

func (s *ApiUsageService) summaryHandler(w http.ResponseWriter, r *http.Request) {
	options := queryOptionsFromContext(r)
	if options == nil {
		platformweb.InternalServerError(r.Context(), w, errors.New("query options missing"))
		return
	}

	results, err := s.app.Repository.Breakdown("tenant-123", options)
	if err != nil {
		platformweb.InternalServerError(r.Context(), w, err)
		return
	}

	platformweb.WriteJSON(r.Context(), w, results)
}

func (s *ApiUsageService) timeoutHandler(w http.ResponseWriter, r *http.Request) {
	sleep := r.URL.Query().Get("sleep")
	if sleep != "" {
		time.Sleep(time.Second)
	}

	w.Header().Set("Content-Type", "text/plain")
	w.WriteHeader(http.StatusOK)
	_, _ = w.Write([]byte("timeout probe"))
}

func ExtractOptions() mux.MiddlewareFunc {
	return func(next http.Handler) http.Handler {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			next.ServeHTTP(w, r)
		})
	}
}

func queryOptionsFromContext(_ *http.Request) *model.QueryOptions {
	return &model.QueryOptions{}
}
