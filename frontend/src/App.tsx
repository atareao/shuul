import React, { lazy, Suspense } from "react";
import { BrowserRouter, Routes, Route, Navigate } from "react-router";
import i18n from "i18next";
import { initReactI18next } from "react-i18next";
import LanguageDetector from "i18next-browser-languagedetector";
import Backend from "i18next-http-backend";
import { ConfigProvider, theme } from "antd";

import { AuthContextProvider } from "@/components/auth_context";
import ModeContext, { ModeContextProvider } from "@/components/mode_context";

const PublicLayout = lazy(() => import("@/layouts/public_layout"));
const AdminLayout = lazy(() => import("@/layouts/admin_layout"));
const HomePage = lazy(() => import("@/pages/public/home_page"));
const LogoutPage = lazy(() => import("@/pages/admin/logout_page"));
const DashboardPage = lazy(() => import("@/pages/admin/dashboard_page"));
const RulesPage = lazy(() => import("@/pages/admin/rules_page"));

const ChartsPage = lazy(() => import("@/pages/admin/charts_page"));
const BlocklistsPage = lazy(
  () => import("@/pages/admin/blocklists_page"),
);
const LogsPage = lazy(() => import("@/pages/admin/logs_page"));
const BansPage = lazy(() => import("@/pages/admin/bans_page"));
const TemplatesPage = lazy(() => import("@/pages/admin/templates_page"));
const SettingsPage = lazy(() => import("@/pages/admin/settings_page"));
const RateLimitProfilesPage = lazy(
  () => import("@/pages/admin/rate_limit_profiles_page"),
);

import "@/App.css";

i18n
  .use(Backend)
  .use(LanguageDetector)
  .use(initReactI18next) // passes i18n down to react-i18next
  .init({
    load: "languageOnly",
    lng: localStorage.getItem("i18nextLng") || "es",
    fallbackLng: "en",
    debug: false,
    interpolation: {
      escapeValue: false,
    },
  });
export default class App extends React.Component {
  render = () => {
    return (
      <AuthContextProvider>
        <ModeContextProvider>
          <ModeContext.Consumer>
            {({ isDarkMode }) => {
              console.log(`Rendering App with isDarkMode ${isDarkMode}`);
              const algorithm = isDarkMode
                ? theme.darkAlgorithm
                : theme.defaultAlgorithm;
              const customTheme = {
                algorithm: algorithm,
                token: {
                  colorPrimary: "#fa541c",
                  colorInfo: "#fa541c",
                  fontSize: 16,
                },
              };
              return (
                <ConfigProvider theme={customTheme}>
                  <BrowserRouter>
                    <Suspense fallback={<div>Loading...</div>}>
                      <Routes>
                        <Route path="/" element={<PublicLayout />}>
                          <Route index element={<HomePage />} />
                          {/* `/login` ya no es una ruta propia: un enlace o
                              marcador anterior acaba en la portada, que es la
                              única entrada al flujo SSO. */}
                          <Route path="login" element={<Navigate to="/" replace />} />
                        </Route>
                        <Route path="/admin" element={<AdminLayout />}>
                          <Route index element={<DashboardPage />} />
                          <Route path="logout" element={<LogoutPage />} />
                          <Route path="dashboard" element={<DashboardPage />} />
                          <Route path="rules" element={<RulesPage />} />
                          <Route path="charts" element={<ChartsPage />} />
                          <Route path="blocklists" element={<BlocklistsPage />} />
                          <Route path="logs" element={<LogsPage />} />
                          <Route path="bans" element={<BansPage />} />
                          <Route path="templates" element={<TemplatesPage />} />
                          <Route
                            path="rate-limit-profiles"
                            element={<RateLimitProfilesPage />}
                          />
                          <Route path="settings" element={<SettingsPage />} />
                        </Route>
                      </Routes>
                    </Suspense>
                  </BrowserRouter>
                </ConfigProvider>
              );
            }}
          </ModeContext.Consumer>
        </ModeContextProvider>
      </AuthContextProvider>
    );
  };
}
