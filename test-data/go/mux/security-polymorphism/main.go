package main

import (
	"encoding/json"
	"net/http"
	"time"

	"github.com/gorilla/mux"

	"example.com/cheart/muxsecuritypolymorphism/internal/authmw"
	"example.com/cheart/muxsecuritypolymorphism/internal/model"
)

type staticValidator struct{}

func (staticValidator) Parse(rawToken string) (*authmw.SessionToken, error) {
	claims := authmw.TokenClaims{
		TenantID:     "tenant-123",
		Organization: "org-456",
		Region:       "us-east-1",
		Subject:      rawToken,
		Scopes:       []string{"usage:read", "payments:write"},
		Authorities:  []string{"report:preview"},
		ClientID:     "fixture-client",
		ExpiresAt:    time.Now().Add(time.Hour).Format(time.RFC3339),
		JwtID:        "jwt-789",
	}
	return authmw.PopulateSessionToken(claims)
}

type server struct{}

func newRouter() http.Handler {
	r := mux.NewRouter()
	s := server{}
	cfg := authmw.Config{
		TokenValidator: staticValidator{},
		IgnoredPaths:   []string{"/api/health"},
	}

	r.HandleFunc("/api/health", s.health).Methods(http.MethodGet)

	api := r.PathPrefix("/api").Subrouter()
	api.Use(authmw.AuthMiddleware(cfg))
	api.HandleFunc("/session", s.session).Methods(http.MethodGet)

	reports := api.PathPrefix("/reports").Subrouter()
	reports.Use(authmw.RequireOAuthClaim("usage:read"))
	reports.HandleFunc("/summary", s.summary).Methods(http.MethodGet)

	previewReports := api.PathPrefix("/preview-reports").Subrouter()
	previewReports.Use(authmw.RequireOAuthClaim(authmw.ReportPreviewClaim))
	previewReports.HandleFunc("/summary", s.previewSummary).Methods(http.MethodGet)

	payments := api.PathPrefix("/payments").Subrouter()
	payments.Use(authmw.RequireOAuthClaim("payments:write"))
	payments.HandleFunc("", s.createPayment).Methods(http.MethodPost)

	signed := api.PathPrefix("/signed").Subrouter()
	signed.Use(authmw.ValidateRequestSignature([]byte("fixture-secret")))
	signed.HandleFunc("/metadata", s.updateMetadata).Methods(http.MethodPut)

	public := r.PathPrefix("/public").Subrouter()
	public.Use(authmw.AnonymousRoute())
	public.HandleFunc("/preview", s.preview).Methods(http.MethodGet)

	return r
}

func (server) health(w http.ResponseWriter, r *http.Request) {
	authmw.WriteJSON(r.Context(), w, model.SessionProbeResponse{Authenticated: false})
}

func (server) session(w http.ResponseWriter, r *http.Request) {
	token := authmw.SessionTokenFromContext(r.Context())
	response := model.SessionProbeResponse{Authenticated: token != nil}
	if token != nil {
		response.TenantID = token.TenantID
		response.Subject = token.Subject
	}
	authmw.WriteJSON(r.Context(), w, response)
}

func (server) summary(w http.ResponseWriter, r *http.Request) {
	authmw.WriteJSON(r.Context(), w, model.UsageSummary{
		ResourceBase:  model.ResourceBase{ID: "usage-1", Revision: 2},
		TotalRequests: 42,
	})
}

func (server) previewSummary(w http.ResponseWriter, r *http.Request) {
	authmw.WriteJSON(r.Context(), w, model.UsageSummary{
		ResourceBase:  model.ResourceBase{ID: "preview-1", Revision: 1},
		TotalRequests: 7,
	})
}

func (server) createPayment(w http.ResponseWriter, r *http.Request) {
	payload := &model.PaymentEnvelope{}
	if err := json.NewDecoder(r.Body).Decode(payload); err != nil {
		authmw.BadRequest(r.Context(), w, err)
		return
	}
	authmw.WriteJSON(r.Context(), w, payload)
}

func (server) updateMetadata(w http.ResponseWriter, r *http.Request) {
	payload := model.FlexibleMetadata{}
	if err := json.NewDecoder(r.Body).Decode(&payload); err != nil {
		authmw.BadRequest(r.Context(), w, err)
		return
	}
	authmw.WriteJSON(r.Context(), w, payload)
}

func (server) preview(w http.ResponseWriter, r *http.Request) {
	authmw.WriteJSON(r.Context(), w, model.DynamicEnvelope{})
}

func main() {
	_ = http.ListenAndServe(":0", newRouter())
}
