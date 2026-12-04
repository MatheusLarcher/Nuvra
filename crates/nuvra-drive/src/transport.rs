//! Transporte HTTP trocável: o real usa ureq (TLS rustls); os testes usam um servidor simulado.
//! Nunca registrar URL completa (pode conter código de autorização) nem cabeçalhos.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Patch => "PATCH",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl std::fmt::Debug for HttpRequest {
    // Só método e caminho: sem query, cabeçalhos ou corpo (podem ter credenciais).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let path = url::Url::parse(&self.url)
            .map(|u| u.path().to_owned())
            .unwrap_or_default();
        write!(f, "{} {}", self.method.as_str(), path)
    }
}

impl HttpRequest {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Self {
            method,
            url: url.into(),
            headers: Vec::new(),
            body: None,
        }
    }
    pub fn header(mut self, k: &str, v: impl Into<String>) -> Self {
        self.headers.push((k.to_owned(), v.into()));
        self
    }
    pub fn form(mut self, pairs: &[(&str, &str)]) -> Self {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(pairs)
            .finish();
        self.body = Some(body.into_bytes());
        self.header("Content-Type", "application/x-www-form-urlencoded")
    }
    pub fn json(mut self, v: &serde_json::Value) -> Self {
        self.body = Some(serde_json::to_vec(v).unwrap_or_default());
        self.header("Content-Type", "application/json; charset=UTF-8")
    }
    pub fn header_value(&self, k: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
        }
    }
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
}

/// Falha de transporte (sem resposta HTTP): sempre tratada como "sem conexão".
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("falha de rede: {0}")]
pub struct TransportError(pub String);

pub trait Transport: Send + Sync {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError>;
}

/// Corpo máximo aceito numa resposta (pedaços de download são menores que isto).
const MAX_BODY: u64 = 64 * 1024 * 1024;

pub struct UreqTransport {
    agent: ureq::Agent,
}

impl Default for UreqTransport {
    fn default() -> Self {
        let config = ureq::Agent::config_builder()
            .http_status_as_error(false)
            // A API do Drive e o OAuth não redirecionam; o "308 Resume Incomplete" do envio
            // retomável é resposta de protocolo. Seguir redirecionamento faria o ureq falhar
            // (RedirectFailed) em toda parte com corpo, e o envio ficaria adiado para sempre.
            .max_redirects(0)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(300)))
            .user_agent(concat!("Nuvra/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(config),
        }
    }
}

impl Transport for UreqTransport {
    fn send(&self, req: &HttpRequest) -> Result<HttpResponse, TransportError> {
        let mut b = ureq::http::Request::builder()
            .method(req.method.as_str())
            .uri(&req.url);
        for (k, v) in &req.headers {
            b = b.header(k, v);
        }
        let body = req.body.clone().unwrap_or_default();
        let request = b.body(body).map_err(|e| TransportError(e.to_string()))?;
        let mut resp = self
            .agent
            .run(request)
            .map_err(|e| TransportError(redact(&e.to_string())))?;
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
            .collect();
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_BODY)
            .read_to_vec()
            .map_err(|e| TransportError(redact(&e.to_string())))?;
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
}

/// Remove query strings de mensagens de erro da biblioteca (podem conter códigos).
fn redact(msg: &str) -> String {
    msg.split_whitespace()
        .map(|w| match w.find('?') {
            Some(i) if w.contains("://") => format!("{}?…", &w[..i]),
            _ => w.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_hides_query_and_headers() {
        let r = HttpRequest::new(
            Method::Post,
            "https://oauth2.googleapis.com/token?code=SEGREDO",
        )
        .header("Authorization", "Bearer SEGREDO")
        .form(&[("refresh_token", "SEGREDO")]);
        let s = format!("{r:?}");
        assert_eq!(s, "POST /token");
        assert!(!redact("erro em https://x/y?code=SEGREDO").contains("SEGREDO"));
    }

    /// O envio retomável do Google responde "308 Resume Incomplete" (sem Location) a partes
    /// com corpo. Isso é resposta de protocolo, não redirecionamento: tem que chegar ao cliente.
    #[test]
    fn resumable_308_reaches_the_client_instead_of_failing_as_redirect() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).unwrap();
            s.write_all(
                b"HTTP/1.1 308 Resume Incomplete\r\nRange: bytes=0-3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        });
        let mut req = HttpRequest::new(
            Method::Put,
            format!("http://127.0.0.1:{port}/upload/drive/v3/files?upload_id=x"),
        );
        req.body = Some(b"dado".to_vec());
        let r = UreqTransport::default()
            .send(&req)
            .expect("308 virou erro de transporte");
        assert_eq!(r.status, 308);
        server.join().unwrap();
    }
}
