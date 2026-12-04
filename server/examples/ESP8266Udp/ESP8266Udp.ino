// XCP over WiFi UDP (port 5555) on ESP8266. The same code works with
// EthernetUDP, or pass a connected WiFiClient to XCP.begin() for TCP.
#include <ESP8266WiFi.h>
#include <WiFiUdp.h>
#include <xcp.h>

const char *WIFI_SSID = "your-ssid";
const char *WIFI_PASS = "your-password";

WiFiUDP udp;

volatile uint32_t demo_counter = 0;
volatile float    demo_sine    = 0;
volatile float    demo_gain    = 1.0;
volatile uint8_t  demo_enable  = 1;

void setup() {
  Serial.begin(115200);
  WiFi.begin(WIFI_SSID, WIFI_PASS);
  while (WiFi.status() != WL_CONNECTED) delay(100);
  Serial.println(WiFi.localIP());
  XCP.begin(udp, 5555);
}

void loop() {
  static uint32_t last = 0;
  XCP.loop();
  if (millis() - last >= 10) {
    last += 10;
    if (demo_enable) {
      demo_counter++;
      demo_sine = demo_gain * sin(TWO_PI * (demo_counter % 100) / 100.0);
    }
    XCP.event(0);
  }
}
