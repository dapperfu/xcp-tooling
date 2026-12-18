// XCP on TCP for ESP32. Set the credentials, flash, then connect
// xcp-client to <board-ip>:5555 and load the .a2l written next to the firmware.
#include <WiFi.h>
#include <xcp.h>

const char *ssid = "ssid";
const char *password = "password";

WiFiServer server(5555);
WiFiClient client;

volatile uint32_t XCP_MEAS(demo_counter, "10ms");
volatile float XCP_CAL(demo_gain);

void setup() {
  demo_gain = 1.0f;
  WiFi.begin(ssid, password);
  while (WiFi.status() != WL_CONNECTED) {
    delay(200);
  }
  server.begin();
}

void loop() {
  static uint32_t last = 0;
  if (!client || !client.connected()) {
    WiFiClient next = server.available();
    if (next) {
      client = next;
      XCP_BEGIN(client);
    }
  }
  XCP_POLL();
  if (millis() - last >= 10) {
    last += 10;
    demo_counter++;
    XCP_EVENT("10ms");
  }
}
