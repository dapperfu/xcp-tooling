// XCP over Serial in three lines: begin / loop / event.
// Connect xcp-client to the serial port at 115200 baud and load the .map
// (or the generated .a2l) of this sketch.
#include <xcp.h>

volatile uint32_t XCP_MEAS(demo_counter, "10ms");
volatile float XCP_MEAS(demo_sine, "10ms");
volatile float XCP_CAL(demo_gain);
volatile uint8_t XCP_CAL(demo_enable);

void setup() {
  demo_gain = 1.0;
  demo_enable = 1;
  Serial.begin(115200);
  XCP_BEGIN(Serial);
}

void loop() {
  static uint32_t last = 0;
  XCP_POLL();
  if (millis() - last >= 10) {
    last += 10;
    if (demo_enable) {
      demo_counter++;
      demo_sine = demo_gain * sin(TWO_PI * (demo_counter % 100) / 100.0);
    }
    XCP_EVENT("10ms");
  }
}
