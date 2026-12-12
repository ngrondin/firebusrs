use std::sync::Arc;
use std::thread::sleep;
use std::time::Duration;

use super::dirman::FunctionInfo;
use super::errors::{FunctionError, FunctionTimeoutError, RequestError};
use super::functionfinder::FunctionFinder;
use super::message::MessageType;
use super::nodecore::NodeCore;
use super::payload::Payload;
use super::streamep::StreamEndpoint;
use super::threadman::now_millis;

// Mirrors io.firebus.StreamRequest: polls the function finder for a candidate,
// sends a RequestStream, waits for the PROGRESS acknowledgement and the
// StreamAccept (or a refusal), and hands back the live StreamEndpoint.
pub struct StreamRequest {
    node_core: Arc<NodeCore>,
    stream_name: String,
    request_payload: Arc<Payload>,
    requestor_function_name: Option<String>,
    sub_timeout: i32
}

impl StreamRequest {
    // Time to wait for the first response (PROGRESS or STREAMACCEPT) from a
    // single provider before trying the next candidate.
    const PER_CANDIDATE_TIMEOUT_MS: i64 = 500;

    pub fn new(
        node_core: Arc<NodeCore>,
        stream_name: &str,
        request_payload: Arc<Payload>,
        requestor_function_name: Option<String>,
        sub_timeout: i32
    ) -> Self {
        Self {
            node_core,
            stream_name: String::from(stream_name),
            request_payload,
            requestor_function_name,
            sub_timeout
        }
    }

    // Mirrors buildFailureMessage.
    fn build_failure_message(&self, candidates_seen: usize, unavailable_count: usize, no_response_node_ids: &[u32]) -> String {
        if candidates_seen == 0 {
            return format!("Stream {} could not be found", self.stream_name);
        }
        if unavailable_count > 0 {
            return format!(
                "Stream {} is unavailable: {} attempt(s) rejected because provider(s) are at maximum concurrent executions",
                self.stream_name,
                unavailable_count
            );
        }
        format!(
            "Stream {} request timed out waiting for provider node(s) {:?} to respond within {}ms",
            self.stream_name,
            no_response_node_ids,
            self.sub_timeout
        )
    }

    pub fn initiate(&self) -> Result<Arc<StreamEndpoint>, RequestError> {
        let mut endpoint: Option<Arc<StreamEndpoint>> = None;
        let mut last_requested: Option<Arc<FunctionInfo>> = None;
        let mut finder = FunctionFinder::new(self.node_core.clone(), &self.stream_name);
        let expiry = now_millis() + self.sub_timeout as i64;
        let mut candidates_seen = 0usize;
        let mut unavailable_count = 0usize;
        let mut no_response_node_ids: Vec<u32> = Vec::new();

        while endpoint.is_none() && now_millis() < expiry {
            let remaining = expiry - now_millis();
            finder.set_max_wait(remaining);
            let fi = match finder.find_next() {
                Some(fi) => fi,
                None => continue
            };
            candidates_seen += 1;
            if last_requested.as_ref().map(|prev| Arc::ptr_eq(prev, &fi)).unwrap_or(false) {
                sleep(Duration::from_millis((1000i64).min((expiry - now_millis()).max(0)) as u64));
            }
            last_requested = Some(fi.clone());
            let remaining = expiry - now_millis();
            if remaining <= 0 {
                break;
            }
            let wait = Self::PER_CANDIDATE_TIMEOUT_MS.min(remaining);
            eprintln!("fb.stream.request.send node={}", fi.get_node_id());
            let req_msg = self.node_core.message_generator.new_message(
                fi.get_node_id(),
                MessageType::RequestStream,
                &self.stream_name,
                self.request_payload.clone()
            );
            let corr = self.node_core.corrman.send(req_msg, None, wait);
            let mut resp = self.node_core.corrman.wait_for_response(corr, wait as i32);
            if resp.is_some() {
                while resp.is_some() && now_millis() < expiry {
                    let msg = resp.take().unwrap();
                    match msg.message_type {
                        MessageType::StreamError => {
                            let error_message = msg.payload.get_string();
                            let error_code: i32 = msg.payload.get_meta("errorcode").parse().unwrap_or(0);
                            fi.returned_error();
                            self.node_core.corrman.remove_entry(corr);
                            return Err(RequestError::Service(FunctionError::with_code(&error_message, error_code)));
                        }
                        MessageType::FunctionUnavailable => {
                            eprintln!(
                                "fb.stream.request.unavailable stream={} node={}",
                                self.stream_name,
                                fi.get_node_id()
                            );
                            fi.was_unavailable();
                            unavailable_count += 1;
                            self.node_core.corrman.remove_entry(corr);
                            break;
                        }
                        MessageType::StreamAccept => {
                            let accept_payload = msg.payload.clone();
                            let remote_correlation: i32 = accept_payload.get_meta("correlationid").parse().unwrap_or(0);
                            // Let the stream server expire first.
                            let idle_timeout: i64 = accept_payload.get_meta("timeout").parse().unwrap_or(0) + 2000;
                            let ep = StreamEndpoint::new(
                                self.node_core.ctx.clone(),
                                &self.stream_name,
                                corr,
                                remote_correlation,
                                0,
                                fi.get_node_id()
                            );
                            ep.set_accept_payload(accept_payload);
                            ep.set_request_payload(self.request_payload.clone());
                            self.node_core.corrman.set_listener_on_entry(
                                corr,
                                ep.clone(),
                                self.requestor_function_name.as_deref(),
                                &self.node_core.stream_threads,
                                idle_timeout
                            );
                            ep.activate();
                            fi.was_succesful();
                            endpoint = Some(ep);
                            break;
                        }
                        MessageType::Progress => {
                            // The provider has the request and is working on it: stay with this
                            // candidate and wait for the stream accept for the rest of the
                            // overall budget, instead of giving up on the short per-candidate
                            // probe.
                            fi.returned_progress();
                            resp = self.node_core.corrman.wait_for_response(corr, (expiry - now_millis()).max(0) as i32);
                        }
                        _ => {}
                    }
                    if now_millis() > expiry {
                        eprintln!(
                            "fb.stream.request.timeout stream={} node={} corr={}",
                            self.stream_name,
                            fi.get_node_id(),
                            corr
                        );
                        fi.timed_out_while_executing();
                        self.node_core.corrman.remove_entry(corr);
                        return Err(RequestError::Timeout(FunctionTimeoutError::new(&format!(
                            "Stream request {} has timed out while executing (corr: {})",
                            self.stream_name, corr
                        ))));
                    }
                }
            } else {
                eprintln!(
                    "fb.stream.request.noresp stream={} node={} corr={}",
                    self.stream_name,
                    fi.get_node_id(),
                    corr
                );
                fi.did_not_respond();
                no_response_node_ids.push(fi.get_node_id());
                self.node_core.corrman.remove_entry(corr);
            }
        }

        match endpoint {
            Some(ep) => Ok(ep),
            None => Err(RequestError::Timeout(FunctionTimeoutError::new(&self.build_failure_message(
                candidates_seen,
                unavailable_count,
                &no_response_node_ids
            ))))
        }
    }
}
