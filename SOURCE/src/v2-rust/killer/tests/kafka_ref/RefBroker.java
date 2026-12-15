// A reference Kafka "broker" for checking the Killer Kafka client against Apache Kafka's own protocol code.
//
// It is NOT a real broker: it keeps topics in memory, has one node, and does no replication. What it does is parse
// every request with kafka-clients' official parsers (RequestHeader.parse, AbstractRequest.parseRequest, which
// rejects trailing bytes, and MemoryRecords with batch CRC validation) and build every response with kafka-clients'
// official message classes and record builder. A byte the Killer client gets wrong shows up here as a parse
// failure, and a response the Killer client cannot read shows up as a client error.
//
// Build and run (see tests/kafka_native.rs, the test `reference_codecs_when_kafka_clients_is_available`):
//   javac -cp kafka-clients-3.4.1.jar:slf4j-api-2.0.7.jar -d out RefBroker.java
//   java -cp out:kafka-clients-3.4.1.jar:slf4j-api-2.0.7.jar RefBroker <port> [none|gzip] [min-produce-version]
// It prints "READY <port>" when listening, then one line per request: "REQ <api> v<version> <hex of the frame>".
import org.apache.kafka.common.header.Header;
import org.apache.kafka.common.message.ApiVersionsResponseData;
import org.apache.kafka.common.message.FetchRequestData;
import org.apache.kafka.common.message.FetchResponseData;
import org.apache.kafka.common.message.ListOffsetsRequestData;
import org.apache.kafka.common.message.ListOffsetsResponseData;
import org.apache.kafka.common.message.MetadataRequestData;
import org.apache.kafka.common.message.MetadataResponseData;
import org.apache.kafka.common.message.ProduceRequestData;
import org.apache.kafka.common.message.ProduceResponseData;
import org.apache.kafka.common.protocol.ApiKeys;
import org.apache.kafka.common.protocol.ApiMessage;
import org.apache.kafka.common.protocol.MessageUtil;
import org.apache.kafka.common.record.CompressionType;
import org.apache.kafka.common.record.MemoryRecords;
import org.apache.kafka.common.record.MemoryRecordsBuilder;
import org.apache.kafka.common.record.Record;
import org.apache.kafka.common.record.RecordBatch;
import org.apache.kafka.common.record.TimestampType;
import org.apache.kafka.common.requests.AbstractRequest;
import org.apache.kafka.common.requests.FetchRequest;
import org.apache.kafka.common.requests.ListOffsetsRequest;
import org.apache.kafka.common.requests.MetadataRequest;
import org.apache.kafka.common.requests.ProduceRequest;
import org.apache.kafka.common.requests.RequestHeader;

import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.nio.ByteBuffer;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

public class RefBroker {
    static final class Rec {
        long ts;
        byte[] key;
        byte[] value;
        Header[] headers;
    }

    static final Map<String, List<List<Rec>>> TOPICS = new ConcurrentHashMap<>();
    static int port;
    static CompressionType compression = CompressionType.NONE;
    static int minProduce = 0;

    public static void main(String[] args) throws Exception {
        port = Integer.parseInt(args[0]);
        if (args.length > 1 && args[1].equals("gzip")) {
            compression = CompressionType.GZIP;
        }
        if (args.length > 2) {
            minProduce = Integer.parseInt(args[2]);
        }
        List<List<Rec>> t1 = new ArrayList<>();
        t1.add(new ArrayList<>());
        t1.add(new ArrayList<>());
        TOPICS.put("t1", t1);
        ServerSocket ss = new ServerSocket(port, 50, InetAddress.getByName("127.0.0.1"));
        System.out.println("READY " + port);
        System.out.flush();
        while (true) {
            Socket s = ss.accept();
            Thread t = new Thread(() -> serve(s));
            t.setDaemon(true);
            t.start();
        }
    }

    static String hex(byte[] b) {
        StringBuilder sb = new StringBuilder();
        for (byte x : b) {
            sb.append(String.format("%02x", x));
        }
        return sb.toString();
    }

    static void serve(Socket s) {
        try (s; DataInputStream in = new DataInputStream(s.getInputStream());
             DataOutputStream out = new DataOutputStream(s.getOutputStream())) {
            while (true) {
                int len = in.readInt();
                byte[] frame = new byte[len];
                in.readFully(frame);
                ByteBuffer buf = ByteBuffer.wrap(frame);
                RequestHeader h = RequestHeader.parse(buf);
                ApiKeys key = h.apiKey();
                short v = h.apiVersion();
                synchronized (RefBroker.class) {
                    System.out.println("REQ " + key + " v" + v + " " + hex(frame));
                    System.out.flush();
                }
                AbstractRequest req = AbstractRequest.parseRequest(key, v, buf).request;
                if (buf.hasRemaining()) {
                    throw new IllegalStateException("unconsumed bytes in " + key);
                }
                ApiMessage resp;
                switch (key) {
                    case API_VERSIONS:
                        resp = apiVersions();
                        break;
                    case METADATA:
                        resp = metadata((MetadataRequest) req);
                        break;
                    case PRODUCE:
                        resp = produce((ProduceRequest) req);
                        break;
                    case FETCH:
                        resp = fetch((FetchRequest) req);
                        break;
                    case LIST_OFFSETS:
                        resp = listOffsets((ListOffsetsRequest) req);
                        break;
                    default:
                        throw new IllegalStateException("unexpected " + key);
                }
                ByteBuffer body = MessageUtil.toByteBuffer(resp, v);
                byte[] bb = new byte[body.remaining()];
                body.get(bb);
                out.writeInt(4 + bb.length);
                out.writeInt(h.correlationId());
                out.write(bb);
                out.flush();
            }
        } catch (java.io.EOFException e) {
            // client left
        } catch (Throwable e) {
            System.err.println("ERR " + e);
            e.printStackTrace();
        }
    }

    static ApiVersionsResponseData apiVersions() {
        ApiVersionsResponseData d = new ApiVersionsResponseData();
        d.setErrorCode((short) 0);
        for (ApiKeys k : new ApiKeys[] {ApiKeys.PRODUCE, ApiKeys.FETCH, ApiKeys.LIST_OFFSETS, ApiKeys.METADATA, ApiKeys.API_VERSIONS}) {
            short lo = k.oldestVersion();
            if (k == ApiKeys.PRODUCE) {
                lo = (short) Math.max(lo, minProduce);
            }
            d.apiKeys().add(new ApiVersionsResponseData.ApiVersion().setApiKey(k.id).setMinVersion(lo).setMaxVersion(k.latestVersion()));
        }
        return d;
    }

    static MetadataResponseData metadata(MetadataRequest req) {
        MetadataRequestData rd = req.data();
        MetadataResponseData d = new MetadataResponseData();
        d.brokers().add(new MetadataResponseData.MetadataResponseBroker().setNodeId(0).setHost("127.0.0.1").setPort(port));
        d.setClusterId("ref");
        d.setControllerId(0);
        List<String> names = new ArrayList<>();
        if (rd.topics() == null) {
            names.addAll(TOPICS.keySet());
        } else {
            for (MetadataRequestData.MetadataRequestTopic t : rd.topics()) {
                names.add(t.name());
            }
        }
        for (String n : names) {
            List<List<Rec>> parts = TOPICS.get(n);
            if (parts == null && rd.allowAutoTopicCreation() && rd.topics() != null) {
                parts = new ArrayList<>();
                parts.add(new ArrayList<>());
                TOPICS.put(n, parts);
            }
            MetadataResponseData.MetadataResponseTopic t = new MetadataResponseData.MetadataResponseTopic().setName(n);
            if (parts == null) {
                t.setErrorCode((short) 3);
            } else {
                for (int i = 0; i < parts.size(); i++) {
                    t.partitions().add(new MetadataResponseData.MetadataResponsePartition().setPartitionIndex(i).setLeaderId(0)
                            .setReplicaNodes(List.of(0)).setIsrNodes(List.of(0)));
                }
            }
            d.topics().add(t);
        }
        return d;
    }

    static byte[] bytes(java.nio.ByteBuffer b) {
        if (b == null) {
            return null;
        }
        byte[] a = new byte[b.remaining()];
        b.duplicate().get(a);
        return a;
    }

    static ProduceResponseData produce(ProduceRequest req) {
        ProduceRequestData rd = req.data();
        if (rd.transactionalId() != null) {
            throw new IllegalStateException("transactional id set");
        }
        ProduceResponseData d = new ProduceResponseData();
        for (ProduceRequestData.TopicProduceData td : rd.topicData()) {
            ProduceResponseData.TopicProduceResponse tr = new ProduceResponseData.TopicProduceResponse().setName(td.name());
            for (ProduceRequestData.PartitionProduceData pd : td.partitionData()) {
                ProduceResponseData.PartitionProduceResponse pr = new ProduceResponseData.PartitionProduceResponse().setIndex(pd.index());
                List<List<Rec>> parts = TOPICS.get(td.name());
                if (parts == null || pd.index() >= parts.size()) {
                    pr.setErrorCode((short) 3).setBaseOffset(-1);
                } else {
                    MemoryRecords mr = (MemoryRecords) pd.records();
                    List<Rec> log = parts.get(pd.index());
                    synchronized (log) {
                        long base = log.size();
                        for (RecordBatch b : mr.batches()) {
                            b.ensureValid();
                            if (b.magic() != 2) {
                                throw new IllegalStateException("magic " + b.magic());
                            }
                            if (b.compressionType() != CompressionType.NONE) {
                                throw new IllegalStateException("compressed produce batch");
                            }
                            for (Record r : b) {
                                Rec x = new Rec();
                                x.ts = r.timestamp();
                                x.key = bytes(r.key());
                                x.value = bytes(r.value());
                                x.headers = r.headers();
                                log.add(x);
                            }
                        }
                        pr.setErrorCode((short) 0).setBaseOffset(base).setLogAppendTimeMs(-1);
                    }
                }
                tr.partitionResponses().add(pr);
            }
            d.responses().add(tr);
        }
        return d;
    }

    static FetchResponseData fetch(FetchRequest req) {
        FetchRequestData rd = req.data();
        FetchResponseData d = new FetchResponseData();
        for (FetchRequestData.FetchTopic ft : rd.topics()) {
            FetchResponseData.FetchableTopicResponse tr = new FetchResponseData.FetchableTopicResponse().setTopic(ft.topic());
            for (FetchRequestData.FetchPartition fp : ft.partitions()) {
                FetchResponseData.PartitionData pd = new FetchResponseData.PartitionData().setPartitionIndex(fp.partition());
                List<List<Rec>> parts = TOPICS.get(ft.topic());
                if (parts == null || fp.partition() >= parts.size()) {
                    pd.setErrorCode((short) 3).setHighWatermark(-1).setLastStableOffset(-1).setRecords(MemoryRecords.EMPTY);
                } else {
                    List<Rec> log = parts.get(fp.partition());
                    synchronized (log) {
                        long end = log.size();
                        if (fp.fetchOffset() > end) {
                            pd.setErrorCode((short) 1);
                            pd.setHighWatermark(end).setLastStableOffset(end).setRecords(MemoryRecords.EMPTY);
                        } else {
                            MemoryRecordsBuilder mb = MemoryRecords.builder(ByteBuffer.allocate(1024), compression,
                                    TimestampType.CREATE_TIME, fp.fetchOffset());
                            long budget = fp.partitionMaxBytes();
                            for (long i = fp.fetchOffset(); i < end; i++) {
                                Rec r = log.get((int) i);
                                int size = 40 + (r.key == null ? 0 : r.key.length) + (r.value == null ? 0 : r.value.length);
                                if (i > fp.fetchOffset() && size > budget) {
                                    break;
                                }
                                budget -= size;
                                mb.appendWithOffset(i, r.ts, r.key, r.value, r.headers);
                            }
                            pd.setErrorCode((short) 0).setHighWatermark(end).setLastStableOffset(end).setRecords(mb.build());
                        }
                    }
                }
                tr.partitions().add(pd);
            }
            d.responses().add(tr);
        }
        return d;
    }

    static ListOffsetsResponseData listOffsets(ListOffsetsRequest req) {
        ListOffsetsRequestData rd = req.data();
        ListOffsetsResponseData d = new ListOffsetsResponseData();
        for (ListOffsetsRequestData.ListOffsetsTopic t : rd.topics()) {
            ListOffsetsResponseData.ListOffsetsTopicResponse tr = new ListOffsetsResponseData.ListOffsetsTopicResponse().setName(t.name());
            for (ListOffsetsRequestData.ListOffsetsPartition p : t.partitions()) {
                ListOffsetsResponseData.ListOffsetsPartitionResponse pr =
                        new ListOffsetsResponseData.ListOffsetsPartitionResponse().setPartitionIndex(p.partitionIndex());
                List<List<Rec>> parts = TOPICS.get(t.name());
                if (parts == null || p.partitionIndex() >= parts.size()) {
                    pr.setErrorCode((short) 3);
                } else {
                    long end = parts.get(p.partitionIndex()).size();
                    pr.setErrorCode((short) 0).setTimestamp(-1).setOffset(p.timestamp() == -2 ? 0 : end);
                }
                tr.partitions().add(pr);
            }
            d.topics().add(tr);
        }
        return d;
    }
}
