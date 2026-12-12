// Java-side partner node for the Rust cross-language interop test
// (tests/phase4.rs). Started by the test with:
//   java -cp <classes> Interop <network> <password> <port>
//
// Registers the "echo" service and the "jstream" stream, prints JAVA-READY,
// then (once the Rust node has dialed in and the handshake snapshots have
// exchanged function lists) makes the reverse-direction calls:
//   requestService("recho")      -> JAVA-REQ-OK <response>
//   requestStream("rstream")     -> sends 3 chunks, waits for the close,
//                                    then prints JAVA-STREAM-OK
// and finally JAVA-DONE.
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

import io.firebus.Firebus;
import io.firebus.Payload;
import io.firebus.StreamEndpoint;
import io.firebus.exceptions.FunctionErrorException;
import io.firebus.information.ServiceInformation;
import io.firebus.information.StreamInformation;
import io.firebus.interfaces.ServiceProvider;
import io.firebus.interfaces.StreamHandler;
import io.firebus.interfaces.StreamProvider;

public class Interop {
    public static void main(String[] args) throws Exception {
        String network = args[0];
        String password = args[1];
        int port = Integer.parseInt(args[2]);

        Firebus fb = new Firebus(port, network, password);

        fb.registerServiceProvider("echo", new ServiceProvider() {
            public Payload service(Payload payload) throws FunctionErrorException {
                return new Payload("jecho:" + payload.getString());
            }
            public ServiceInformation getServiceInformation() {
                return null;
            }
        }, 10);

        fb.registerStreamProvider("jstream", new StreamProvider() {
            public Payload acceptStream(Payload payload, StreamEndpoint endpoint) throws FunctionErrorException {
                endpoint.setHandler(new StreamHandler() {
                    public void receiveStreamData(Payload p) {
                        System.out.println("JSTREAM-RECV " + p.getString());
                    }
                    public void streamClosed() {
                        System.out.println("JSTREAM-CLOSED");
                    }
                    public void streamError(FunctionErrorException error) {
                        System.out.println("JSTREAM-ERROR " + error.getMessage());
                    }
                });
                for (int i = 1; i <= 3; i++) {
                    endpoint.send(new Payload("jtick " + i));
                }
                endpoint.close();
                return null;
            }
            public int getStreamIdleTimeout() {
                return 30000;
            }
            public StreamInformation getStreamInformation() {
                return null;
            }
        }, 10);

        System.out.println("JAVA-READY port=" + port + " nid=" + fb.getNodeId());
        System.out.flush();

        // Give the Rust node time to dial in; the handshake snapshots then carry
        // the Rust "recho"/"rstream" functions to this node.
        Thread.sleep(6000);

        Payload resp = fb.requestService("recho", new Payload("from java"), 20000);
        System.out.println("JAVA-REQ-OK " + resp.getString());
        System.out.flush();

        StreamEndpoint ep = fb.requestStream("rstream", new Payload("from java"), 20000);
        final CountDownLatch closed = new CountDownLatch(1);
        ep.setHandler(new StreamHandler() {
            public void receiveStreamData(Payload p) {
                System.out.println("JRSTREAM-RECV " + p.getString());
            }
            public void streamClosed() {
                closed.countDown();
            }
            public void streamError(FunctionErrorException error) {
                System.out.println("JRSTREAM-ERROR " + error.getMessage());
            }
        });
        for (int i = 1; i <= 3; i++) {
            ep.send(new Payload("jline " + i));
        }
        ep.close();
        if (!closed.await(20, TimeUnit.SECONDS)) {
            System.out.println("JRSTREAM-TIMEOUT");
        } else {
            System.out.println("JAVA-STREAM-OK");
        }
        System.out.println("JAVA-DONE");
        System.out.flush();
    }
}
